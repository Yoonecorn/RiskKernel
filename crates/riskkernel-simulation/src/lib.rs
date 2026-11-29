#![deny(unsafe_code)]

#[cfg(all(feature = "accelerate", target_os = "macos"))]
#[allow(unsafe_code)]
mod accelerate;

mod indexed;
#[cfg(all(target_os = "macos", target_arch = "aarch64", target_feature = "neon"))]
#[allow(unsafe_code)]
mod indexed_first_block;
mod retention;

pub use indexed::RngMetadata;
pub use retention::bounded_tail;

use indexed::Indexed;
use rand_distr::ChiSquared;
use rayon::prelude::*;
use retention::TailHeap;
use riskkernel_core::{Error, Result, dot};
use riskkernel_models::{Confidence, Empirical, Mean, Model, Representation};
use serde::Serialize;
use std::io::{self, Write};

pub const REDUCTION_CHUNK: usize = 1 << 16;
const WORKER_STACK_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Scalar,
    Asset,
}

#[derive(Clone, Copy)]
enum AssetBackend {
    Portable,
    #[cfg(all(feature = "accelerate", target_os = "macos"))]
    Accelerate,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(tag = "name", rename_all = "kebab-case")]
pub enum Distribution {
    Gaussian,
    StudentT { df: f64 },
}

#[derive(Clone, Debug)]
pub struct Config {
    pub engine: Engine,
    pub distribution: Distribution,
    pub seed: u64,
    pub scenarios: usize,
    pub batch_size: usize,
    pub threads: usize,
    pub memory_budget_mib: usize,
}

#[derive(Debug, Serialize)]
pub struct Simulation {
    pub mean: f64,
    pub variance: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub tails: Vec<Empirical>,
    pub memory_bytes: usize,
    pub rng: RngMetadata,
    pub workers: usize,
}

struct Plan {
    memory_bytes: usize,
    global_tail: usize,
    worker_tail: usize,
    batch: usize,
    chunk: usize,
    chunks: usize,
    workers: usize,
}

/// Loaded history heap charge and exact logical limit for CLI preflight.
pub struct LoadedHistoryBudget {
    pub history_bytes: usize,
    pub limit_bytes: usize,
}

enum Memory {
    InferredHistory { fitted_model_bytes: usize },
    LoadedHistory(LoadedHistoryBudget),
}

/// Check a conservative logical memory estimate before fitting the model.
pub fn estimate_memory(
    assets: usize,
    observations: usize,
    representation: Representation,
    confidence: &[Confidence],
    config: &Config,
    export: bool,
) -> Result<usize> {
    plan(
        assets,
        observations,
        representation,
        confidence,
        config,
        export,
        Memory::InferredHistory {
            fitted_model_bytes: 0,
        },
    )
    .map(|plan| plan.memory_bytes)
}

/// Check the CLI logical budget with the full loaded history charge. The other
/// model and simulation allocations still use the fitting window dimensions.
pub fn estimate_memory_with_loaded_history(
    assets: usize,
    observations: usize,
    representation: Representation,
    confidence: &[Confidence],
    config: &Config,
    export: bool,
    budget: LoadedHistoryBudget,
) -> Result<usize> {
    plan(
        assets,
        observations,
        representation,
        confidence,
        config,
        export,
        Memory::LoadedHistory(budget),
    )
    .map(|plan| plan.memory_bytes)
}

fn dimensions_error() -> Error {
    Error::new(7, "simulation memory dimensions exceed representable sizes")
}

fn plan(
    assets: usize,
    observations: usize,
    representation: Representation,
    confidence: &[Confidence],
    config: &Config,
    export: bool,
    memory: Memory,
) -> Result<Plan> {
    if assets == 0 || observations < 2 {
        return Err(Error::numerical(
            "simulation needs a fitted model with assets and at least two observations",
        ));
    }
    if config.batch_size == 0 || config.threads == 0 {
        return Err(Error::input("batch size and thread count must be positive"));
    }
    if let Distribution::StudentT { df } = config.distribution
        && (!df.is_finite() || df <= 2.0)
    {
        return Err(Error::input(
            "Student-t degrees of freedom must be finite and greater than 2",
        ));
    }
    indexed::validate_range(
        config.scenarios,
        if config.engine == Engine::Asset {
            observations
        } else {
            1
        },
    )?;
    let global_tail = retention::capacity(config.scenarios, confidence)?;
    let chunk = REDUCTION_CHUNK.min(config.scenarios);
    let chunks = config.scenarios.div_ceil(chunk);
    let batch = config.batch_size.min(chunk);
    let workers = config.threads.min(chunks);
    let worker_tail = global_tail.min(chunk);

    let multiply = |a: usize, b: usize| a.checked_mul(b).ok_or_else(dimensions_error);
    let add = |a: usize, b: usize| a.checked_add(b).ok_or_else(dimensions_error);
    let history_cells = multiply(assets, observations)?;
    let covariance_cells = match representation {
        Representation::Dense => multiply(assets, assets)?,
        Representation::Data => 0,
    };
    let model_cells = add(add(multiply(2, history_cells)?, covariance_cells)?, assets)?;
    let model_bytes = multiply(model_cells, size_of::<f64>())?;
    let (model_bytes, history_bytes) = match &memory {
        Memory::InferredHistory { fitted_model_bytes } => (
            model_bytes.max(*fitted_model_bytes),
            add(
                multiply(history_cells, size_of::<f64>())?,
                multiply(observations, size_of::<Vec<f64>>())?,
            )?,
        ),
        Memory::LoadedHistory(budget) => (model_bytes, budget.history_bytes),
    };
    // Scratch for the model projection, losses and gradient returned by the batch moments path.
    let fit_scratch = multiply(
        add(multiply(6, observations)?, multiply(2, assets)?)?,
        size_of::<f64>(),
    )?;
    let batch_columns = match config.engine {
        Engine::Scalar => 1,
        Engine::Asset => add(add(observations, assets)?, 2)?,
    };
    let mut worker_cells = add(worker_tail, multiply(batch, batch_columns)?)?;
    if export {
        worker_cells = add(worker_cells, chunk)?;
        multiply(config.scenarios, size_of::<f64>())?;
    }
    let mut worker_bytes = add(
        multiply(worker_cells, size_of::<f64>())?,
        size_of::<Worker>(),
    )?;
    if workers > 1 {
        worker_bytes = add(worker_bytes, WORKER_STACK_BYTES)?;
    }
    let tail_bytes = multiply(multiply(global_tail, 2)?, size_of::<f64>())?;
    let output_bytes = multiply(confidence.len(), size_of::<Empirical>() + 256)?;
    let bytes = [
        model_bytes,
        history_bytes,
        fit_scratch,
        multiply(workers, worker_bytes)?,
        tail_bytes,
        output_bytes,
    ]
    .into_iter()
    .try_fold(0, add)?;
    let budget = match memory {
        Memory::InferredHistory { .. } => multiply(config.memory_budget_mib, 1 << 20)?,
        Memory::LoadedHistory(budget) => budget.limit_bytes,
    };
    if bytes > budget {
        return Err(Error::new(
            7,
            format!("simulation needs {bytes} logical bytes, budget is {budget} bytes"),
        ));
    }
    Ok(Plan {
        memory_bytes: bytes,
        global_tail,
        worker_tail,
        batch,
        chunk,
        chunks,
        workers,
    })
}

enum Projection<'a> {
    Scalar {
        mean: f64,
        deviation: f64,
    },
    Asset {
        model: &'a Model,
        exposures: &'a [f64],
        mean: Mean,
    },
}

struct Kernel<'a> {
    projection: Projection<'a>,
    backend: AssetBackend,
    student: Option<(ChiSquared<f64>, f64)>,
}

impl Kernel<'_> {
    fn scale(&self, index: usize, rng: &mut Indexed) -> Result<f64> {
        self.student.map_or(Ok(1.0), |(sampler, numerator)| {
            let denominator = rng.chi2(index, &sampler)?;
            // Taking roots before division avoids overflow for adjacent-to-two degrees
            // of freedom and extremely small draws.
            Error::finite(numerator / denominator.sqrt(), "Student-t scale")
        })
    }

    fn sample_batch(&self, start: usize, work: &mut Worker, len: usize) -> Result<()> {
        match self.projection {
            Projection::Scalar { mean, deviation } => {
                if deviation == 0.0 {
                    work.losses[..len].fill(mean);
                } else {
                    let mut normal = [0.0];
                    for (index, loss) in work.losses[..len].iter_mut().enumerate() {
                        let scenario = start + index;
                        work.rng.normals(scenario, &mut normal)?;
                        let scale = self.scale(scenario, &mut work.rng)?;
                        *loss = Error::finite(
                            mean + deviation * (normal[0] * scale),
                            "scalar scenario loss",
                        )?;
                    }
                }
            }
            Projection::Asset {
                model,
                exposures,
                mean,
            } => {
                let obs = model.observations();
                let assets = model.assets();
                let divisor = ((obs - 1) as f64).sqrt();
                for (index, normals) in work.normals[..len * obs].chunks_exact_mut(obs).enumerate()
                {
                    let scenario = start + index;
                    work.rng.normals(scenario, normals)?;
                    work.scales[index] = self.scale(scenario, &mut work.rng)? / divisor;
                }
                match self.backend {
                    AssetBackend::Portable => {
                        // Each cell uses the same observation order regardless of batch size.
                        for ((normals, shocks), scale) in work.normals[..len * obs]
                            .chunks_exact(obs)
                            .zip(work.shocks[..len * assets].chunks_exact_mut(assets))
                            .zip(&work.scales[..len])
                        {
                            for (asset, shock) in shocks.iter_mut().enumerate() {
                                let center = if mean == Mean::Estimated {
                                    model.means()[asset]
                                } else {
                                    0.0
                                };
                                let projected = normals
                                    .iter()
                                    .zip(model.centered_column(asset))
                                    .map(|(z, r)| z * r)
                                    .sum::<f64>();
                                *shock = Error::finite(
                                    center + scale * projected,
                                    "asset scenario shock",
                                )?;
                            }
                        }
                    }
                    #[cfg(all(feature = "accelerate", target_os = "macos"))]
                    AssetBackend::Accelerate => {
                        let output = &mut work.shocks[..len * assets];
                        accelerate::project(
                            len,
                            assets,
                            obs,
                            &work.normals[..len * obs],
                            model.centered_matrix(),
                            output,
                        )?;
                        for (row, scale) in output.chunks_exact_mut(assets).zip(&work.scales[..len])
                        {
                            for (asset, shock) in row.iter_mut().enumerate() {
                                let center = if mean == Mean::Estimated {
                                    model.means()[asset]
                                } else {
                                    0.0
                                };
                                *shock =
                                    Error::finite(center + scale * *shock, "asset scenario shock")?;
                            }
                        }
                    }
                }
                for (loss, shocks) in work.losses[..len]
                    .iter_mut()
                    .zip(work.shocks[..len * assets].chunks_exact(assets))
                {
                    *loss = Error::finite(-dot(shocks, exposures), "asset scenario loss")?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Statistics {
    count: usize,
    mean: f64,
    m2: f64,
    min: f64,
    max: f64,
}

impl Default for Statistics {
    fn default() -> Self {
        Self {
            count: 0,
            mean: 0.0,
            m2: 0.0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
        }
    }
}

impl Statistics {
    fn push(&mut self, value: f64) {
        self.count += 1;
        self.min = self.min.min(value);
        self.max = self.max.max(value);
        let delta = value - self.mean;
        self.mean += delta / self.count as f64;
        self.m2 += delta * (value - self.mean);
    }

    fn merge(&mut self, other: Self) {
        if self.count == 0 {
            *self = other;
            return;
        }
        let count = self.count + other.count;
        let delta = other.mean - self.mean;
        let ratio = other.count as f64 / count as f64;
        self.mean += delta * ratio;
        self.m2 += other.m2 + delta * (delta * ratio * self.count as f64);
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
        self.count = count;
    }
}

struct Worker {
    rng: Indexed,
    normals: Vec<f64>,
    shocks: Vec<f64>,
    scales: Vec<f64>,
    losses: Vec<f64>,
    export: Option<Vec<f64>>,
    stats: Statistics,
    tail: TailHeap,
}

fn buffer(count: usize) -> Result<Vec<f64>> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| Error::new(7, "could not allocate simulation workspace"))?;
    values.resize(count, 0.0);
    Ok(values)
}

impl Worker {
    fn new(config: &Config, plan: &Plan, model: &Model, export: bool) -> Result<Self> {
        let (normals, shocks, scales) = if config.engine == Engine::Asset {
            (
                buffer(plan.batch * model.observations())?,
                buffer(plan.batch * model.assets())?,
                buffer(plan.batch)?,
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        let export = if export {
            let mut values = buffer(plan.chunk)?;
            values.clear();
            Some(values)
        } else {
            None
        };
        Ok(Self {
            rng: match config.engine {
                Engine::Scalar => Indexed::new_scalar(config.seed),
                Engine::Asset => Indexed::new(config.seed),
            },
            normals,
            shocks,
            scales,
            losses: buffer(plan.batch)?,
            export,
            stats: Statistics::default(),
            tail: TailHeap::new(plan.worker_tail)?,
        })
    }

    fn process(&mut self, kernel: &Kernel<'_>, start: usize, end: usize) -> Result<()> {
        self.stats = Statistics::default();
        if let Some(export) = &mut self.export {
            export.clear();
        }
        for batch in (start..end).step_by(self.losses.len()) {
            let len = self.losses.len().min(end - batch);
            kernel.sample_batch(batch, self, len)?;
            for &loss in &self.losses[..len] {
                self.stats.push(loss);
                self.tail.push(loss);
            }
            if let Some(export) = &mut self.export {
                export.extend_from_slice(&self.losses[..len]);
            }
        }
        Ok(())
    }
}

fn export_losses(writer: &mut dyn Write, values: &[f64]) -> Result<()> {
    // Compact blocks keep this streaming even when the caller provides an unbuffered sink.
    let mut bytes = [0_u8; 8192];
    for block in values.chunks(bytes.len() / size_of::<f64>()) {
        for (value, encoded) in block
            .iter()
            .zip(bytes.as_chunks_mut::<{ size_of::<f64>() }>().0)
        {
            encoded.copy_from_slice(&value.to_le_bytes());
        }
        writer
            .write_all(&bytes[..std::mem::size_of_val(block)])
            .map_err(export_error)?;
    }
    Ok(())
}

fn export_error(error: io::Error) -> Error {
    Error::io(format!("exporting simulation losses: {error}"))
}

/// Generate one-day signed losses and score exact empirical tails. An optional sink
/// receives binary64 little-endian losses in scenario order; sink ownership stays with the caller.
pub fn run(
    model: &Model,
    exposures: &[f64],
    mean: Mean,
    confidence: &[Confidence],
    thin_threshold: f64,
    config: &Config,
    export: Option<&mut dyn Write>,
) -> Result<Simulation> {
    run_with_backend(
        model,
        exposures,
        mean,
        confidence,
        thin_threshold,
        config,
        export,
        AssetBackend::Portable,
    )
}

/// Project batched asset shocks with Apple's single-threaded BLAS on each Rayon worker.
/// Requires the `accelerate` feature and macOS 15 or later. The scalar engine is unchanged.
pub fn run_accelerate(
    model: &Model,
    exposures: &[f64],
    mean: Mean,
    confidence: &[Confidence],
    thin_threshold: f64,
    config: &Config,
    export: Option<&mut dyn Write>,
) -> Result<Simulation> {
    #[cfg(all(feature = "accelerate", target_os = "macos"))]
    {
        if config.engine == Engine::Asset {
            accelerate::check_dimensions(
                config.batch_size.min(REDUCTION_CHUNK).min(config.scenarios),
                model.assets(),
                model.observations(),
            )?;
        }
        run_with_backend(
            model,
            exposures,
            mean,
            confidence,
            thin_threshold,
            config,
            export,
            AssetBackend::Accelerate,
        )
    }
    #[cfg(not(all(feature = "accelerate", target_os = "macos")))]
    {
        let _ = (
            model,
            exposures,
            mean,
            confidence,
            thin_threshold,
            config,
            export,
        );
        Err(Error::input(
            "Accelerate requires a build with the accelerate feature on macOS",
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn run_with_backend(
    model: &Model,
    exposures: &[f64],
    mean: Mean,
    confidence: &[Confidence],
    thin_threshold: f64,
    config: &Config,
    mut export: Option<&mut dyn Write>,
    backend: AssetBackend,
) -> Result<Simulation> {
    if exposures.len() != model.assets() || exposures.iter().any(|x| !x.is_finite()) {
        return Err(Error::input(
            "simulation exposures must be finite and match the fitted model",
        ));
    }
    if !thin_threshold.is_finite() || thin_threshold < 0.0 {
        return Err(Error::input(
            "thin-tail threshold must be finite and nonnegative",
        ));
    }
    let plan = plan(
        model.assets(),
        model.observations(),
        model.representation(),
        confidence,
        config,
        export.is_some(),
        Memory::InferredHistory {
            fitted_model_bytes: model.logical_bytes(),
        },
    )?;
    let student = match config.distribution {
        Distribution::Gaussian => None,
        Distribution::StudentT { df } => {
            let sampler = ChiSquared::new(df).map_err(|err| Error::input(err.to_string()))?;
            Some((sampler, (df - 2.0).sqrt()))
        }
    };
    let projection = match config.engine {
        Engine::Scalar => {
            let moments = model.moments(exposures, mean)?;
            Projection::Scalar {
                mean: moments.mean,
                deviation: moments.variance.sqrt(),
            }
        }
        Engine::Asset => Projection::Asset {
            model,
            exposures,
            mean,
        },
    };
    let kernel = Kernel {
        projection,
        backend,
        student,
    };
    let mut stats = Statistics::default();
    let mut workers = (0..plan.workers)
        .map(|_| Worker::new(config, &plan, model, export.is_some()))
        .collect::<Result<Vec<_>>>()?;
    let mut tail = TailHeap::new(plan.global_tail)?;
    let pool = if plan.workers > 1 {
        Some(
            rayon::ThreadPoolBuilder::new()
                .num_threads(plan.workers)
                .stack_size(WORKER_STACK_BYTES)
                .build()
                .map_err(|err| {
                    Error::new(7, format!("could not start simulation workers: {err}"))
                })?,
        )
    } else {
        None
    };
    for base in (0..plan.chunks).step_by(plan.workers) {
        let active = plan.workers.min(plan.chunks - base);
        let execute = |(i, worker): (usize, &mut Worker)| {
            let start = (base + i) * plan.chunk;
            let end = (start + plan.chunk).min(config.scenarios);
            worker.process(&kernel, start, end)
        };
        let workers = &mut workers[..active];
        if let Some(pool) = &pool {
            pool.install(|| workers.par_iter_mut().enumerate().try_for_each(execute))?;
        } else {
            workers.iter_mut().enumerate().try_for_each(execute)?;
        }
        for worker in workers {
            stats.merge(worker.stats);
            tail.merge(&mut worker.tail);
            if let (Some(writer), Some(values)) = (&mut export, &worker.export) {
                export_losses(*writer, values)?;
            }
        }
    }
    if let Some(writer) = export {
        writer.flush().map_err(export_error)?;
    }
    Ok(Simulation {
        mean: Error::finite(stats.mean, "simulation mean")?,
        variance: Error::finite(
            stats.m2 / stats.count as f64,
            "simulation population variance",
        )?,
        minimum: stats.min,
        maximum: stats.max,
        tails: tail.into_scores(config.scenarios, confidence, thin_threshold)?,
        memory_bytes: plan.memory_bytes,
        rng: RngMetadata::PINNED,
        workers: plan.workers,
    })
}

#[cfg(test)]
mod tests;
