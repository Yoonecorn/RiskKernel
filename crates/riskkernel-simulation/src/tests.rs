use super::*;
use riskkernel_models::empirical;

fn model() -> Model {
    Model::fit(
        &[
            vec![0.03515625, -0.01171875],
            vec![0.03515625, 0.01953125],
            vec![-0.02734375, -0.01171875],
            vec![-0.02734375, 0.01953125],
        ],
        Representation::Data,
        1,
    )
    .unwrap()
}

const X: [f64; 2] = [180.0, -70.0];

fn config() -> Config {
    Config {
        engine: Engine::Scalar,
        distribution: Distribution::Gaussian,
        seed: 42,
        scenarios: 19,
        batch_size: 4,
        threads: 1,
        memory_budget_mib: 128,
    }
}

fn confidence() -> Vec<Confidence> {
    ["0.57", "0.99", "0.9999"]
        .into_iter()
        .map(|level| Confidence::decimal(level).unwrap())
        .collect()
}

fn result_bits(result: &Simulation) -> Vec<u64> {
    [result.mean, result.variance, result.minimum, result.maximum]
        .into_iter()
        .chain(
            result
                .tails
                .iter()
                .flat_map(|tail| [tail.tail.var, tail.tail.es]),
        )
        .map(f64::to_bits)
        .collect()
}

#[test]
fn bounded_tail_matches_full_sort_on_boundaries_ties_and_signed_zero() {
    for n in [1, 2, 100, 2_150] {
        let losses: Vec<_> = (0..n).map(|i| -f64::from(i % 133)).collect();
        let mut levels = confidence();
        levels.extend([
            Confidence::decimal("0.94").unwrap(),
            Confidence::decimal("0.975").unwrap(),
            Confidence::decimal("0.995").unwrap(),
            Confidence::binary(0.94).unwrap(),
        ]);
        let want = empirical(&losses, &levels, 20.0).unwrap();
        let got = bounded_tail(&losses, &levels, 20.0).unwrap();
        for (a, b) in got.iter().zip(want) {
            assert_eq!(a.tail.var.to_bits(), b.tail.var.to_bits());
            assert_eq!(a.tail.es.to_bits(), b.tail.es.to_bits());
            assert_eq!(a.tail_count, b.tail_count);
        }
    }
}

#[test]
fn simulation_is_bit_identical_across_batch_and_thread_counts() {
    for engine in [Engine::Scalar, Engine::Asset] {
        for distribution in [Distribution::Gaussian, Distribution::StudentT { df: 5.0 }] {
            let input = model();
            let levels = confidence();
            let baseline = Config {
                engine,
                distribution,
                scenarios: 2 * REDUCTION_CHUNK + 19,
                batch_size: 128,
                ..config()
            };
            let mut a = Vec::new();
            let first = run(
                &input,
                &X,
                Mean::Estimated,
                &levels,
                20.0,
                &baseline,
                Some(&mut a),
            )
            .unwrap();
            for (threads, batch_size) in [(2, 17), (4, 1000)] {
                let mut b = Vec::new();
                let changed = Config {
                    batch_size,
                    threads,
                    ..baseline
                };
                let second = run(
                    &input,
                    &X,
                    Mean::Estimated,
                    &levels,
                    20.0,
                    &changed,
                    Some(&mut b),
                )
                .unwrap();
                assert!(second.workers > 1);
                assert_eq!(result_bits(&first), result_bits(&second));
                assert_eq!(a, b);
            }

            let losses: Vec<_> = a
                .as_chunks::<8>()
                .0
                .iter()
                .copied()
                .map(f64::from_le_bytes)
                .collect();
            let expected = empirical(&losses, &levels, 20.0).unwrap();
            for (a, b) in expected.iter().zip(&first.tails) {
                assert_eq!(a.tail.var.to_bits(), b.tail.var.to_bits());
                assert_eq!(a.tail.es.to_bits(), b.tail.es.to_bits());
            }
        }
    }
}

#[test]
fn estimated_memory_is_checked_before_writing_to_export() {
    let input = model();
    let levels = confidence();
    let too_small = Config {
        memory_budget_mib: 0,
        ..config()
    };
    assert_eq!(
        estimate_memory(2, 4, Representation::Data, &levels, &too_small, true)
            .unwrap_err()
            .code,
        7
    );
    let mut output = Vec::new();
    assert_eq!(
        run(
            &input,
            &X,
            Mean::Estimated,
            &levels,
            20.0,
            &too_small,
            Some(&mut output)
        )
        .unwrap_err()
        .code,
        7
    );
    assert!(output.is_empty());
    assert_eq!(
        estimate_memory(
            usize::MAX,
            2,
            Representation::Dense,
            &levels,
            &config(),
            false
        )
        .unwrap_err()
        .code,
        7
    );
    let bad_distribution = Config {
        distribution: Distribution::StudentT { df: f64::INFINITY },
        ..config()
    };
    assert_eq!(
        run(
            &input,
            &X,
            Mean::Estimated,
            &levels,
            20.0,
            &bad_distribution,
            None
        )
        .unwrap_err()
        .code,
        3
    );
}

#[test]
fn single_constant_scenario_has_exact_signed_tail() {
    let input = Model::fit(&[vec![0.1], vec![0.1]], Representation::Data, 1).unwrap();
    let config = Config {
        scenarios: 1,
        distribution: Distribution::StudentT { df: 2.000_000_1 },
        ..config()
    };
    let levels = confidence();
    let result = run(
        &input,
        &[100.0],
        Mean::Estimated,
        &levels,
        20.0,
        &config,
        None,
    )
    .unwrap();
    assert_eq!(result.mean, -10.0);
    assert_eq!(result.variance, 0.0);
    assert_eq!(result.minimum, -10.0);
    assert_eq!(result.maximum, -10.0);
    for tail in result.tails {
        assert_eq!(tail.tail.var, -10.0);
        assert_eq!(tail.tail.es, -10.0);
    }
}

#[test]
fn gaussian_parameters_have_conservative_deterministic_tolerances() {
    let input = model();
    let settings = Config {
        scenarios: 32_768,
        ..config()
    };
    for engine in [Engine::Scalar, Engine::Asset] {
        let config = Config { engine, ..settings };
        let result = run(
            &input,
            &X,
            Mean::Estimated,
            &confidence(),
            20.0,
            &config,
            None,
        )
        .unwrap();
        let mean = -(X[0] + X[1]) / 256.0;
        let variance =
            (X[0].powi(2) / 32.0_f64.powi(2) + X[1].powi(2) / 64.0_f64.powi(2)) * (4.0 / 3.0);
        // Two-sided Gaussian 6σ bound is below 2e-9. The χ² Chernoff two-sided
        // bound for a 10% tolerance at 32,768 degrees of freedom is below 1e-30.
        assert!((result.mean - mean).abs() < 6.0 * (variance / config.scenarios as f64).sqrt());
        assert!((result.variance - variance).abs() < 0.1 * variance);
    }
}

#[test]
fn seed_42_scalar_golden_losses() {
    let mut bytes = Vec::new();
    let input = model();
    let cfg = Config {
        scenarios: 4,
        ..config()
    };
    run(
        &input,
        &X,
        Mean::Estimated,
        &confidence(),
        20.0,
        &cfg,
        Some(&mut bytes),
    )
    .unwrap();
    let bits = bytes
        .as_chunks::<8>()
        .0
        .iter()
        .copied()
        .map(u64::from_le_bytes)
        .collect::<Vec<_>>();
    assert_eq!(
        bits,
        [
            0x3f9e_6b34_2bd5_b870,
            0x3ff5_933b_8b1f_a64e,
            0xc012_2be2_24a0_c6fd,
            0x3ff8_6af9_46ba_777e
        ]
    );
}

#[test]
#[ignore = "stat_campaign.sh invokes this exporter and checks it in independent Python"]
fn emit_campaign_samples() {
    use std::{env, fs::File, io::BufWriter, path::PathBuf};

    let output =
        PathBuf::from(env::var_os("RISK_KERNEL_STAT_EXPORT").expect("campaign output directory"));
    #[cfg(all(feature = "accelerate", target_os = "macos"))]
    let backend = if env::var_os("RISK_KERNEL_STAT_ACCELERATE").is_some() {
        AssetBackend::Accelerate
    } else {
        AssetBackend::Portable
    };
    #[cfg(not(all(feature = "accelerate", target_os = "macos")))]
    let backend = AssetBackend::Portable;
    let input = model();
    let levels = [Confidence::decimal("0.99").unwrap()];
    let config = Config {
        scenarios: 32_768,
        batch_size: 512,
        ..config()
    };

    for (distribution, family) in [
        (Distribution::Gaussian, "gaussian"),
        (Distribution::StudentT { df: 5.0 }, "student_t"),
    ] {
        for (engine, pathway) in [(Engine::Scalar, "scalar"), (Engine::Asset, "asset")] {
            let prefix = format!("{family}-{pathway}");
            let mut losses =
                BufWriter::new(File::create(output.join(format!("{prefix}-losses.f64"))).unwrap());
            let mut es =
                BufWriter::new(File::create(output.join(format!("{prefix}-es.f64"))).unwrap());
            let mut shocks = (engine == Engine::Asset).then(|| {
                BufWriter::new(File::create(output.join(format!("{prefix}-shocks.f64"))).unwrap())
            });
            for seed in 100_000..100_032 {
                let settings = Config {
                    engine,
                    distribution,
                    seed,
                    ..config
                };
                let mut observed_losses = Vec::new();
                let result = run_with_backend(
                    &input,
                    &X,
                    Mean::Estimated,
                    &levels,
                    20.0,
                    &settings,
                    Some(&mut observed_losses),
                    backend,
                )
                .unwrap();
                losses.write_all(&observed_losses).unwrap();
                export_losses(&mut es, &[result.tails[0].tail.es]).unwrap();
                if let Some(shocks) = &mut shocks {
                    let plan = plan(
                        2,
                        4,
                        Representation::Data,
                        &levels,
                        &settings,
                        false,
                        Memory::InferredHistory {
                            fitted_model_bytes: input.logical_bytes(),
                        },
                    )
                    .unwrap();
                    let mut worker = Worker::new(&settings, &plan, &input, false).unwrap();
                    let student = match distribution {
                        Distribution::Gaussian => None,
                        Distribution::StudentT { df } => {
                            Some((ChiSquared::new(df).unwrap(), (df - 2.0).sqrt()))
                        }
                    };
                    let kernel = Kernel {
                        backend,
                        projection: Projection::Asset {
                            model: &input,
                            exposures: &X,
                            mean: Mean::Estimated,
                        },
                        student,
                    };
                    for start in (0..settings.scenarios).step_by(plan.batch) {
                        let len = plan.batch.min(settings.scenarios - start);
                        kernel.sample_batch(start, &mut worker, len).unwrap();
                        export_losses(shocks, &worker.shocks[..len * X.len()]).unwrap();
                        // Bind captured multivariate shocks to the production-path losses bitwise.
                        for (index, loss) in worker.losses[..len].iter().enumerate() {
                            let offset = (start + index) * size_of::<f64>();
                            assert_eq!(
                                &observed_losses[offset..offset + size_of::<f64>()],
                                &loss.to_le_bytes()
                            );
                        }
                    }
                }
            }
            losses.flush().unwrap();
            es.flush().unwrap();
            if let Some(mut shocks) = shocks {
                shocks.flush().unwrap();
            }
        }
    }
}

#[cfg(all(feature = "accelerate", target_os = "macos"))]
mod accelerated {
    use super::*;

    fn close(a: f64, b: f64) {
        let scale = a.abs().max(b.abs()).max(1.0);
        assert!((a - b).abs() <= 1e-10 * scale, "{a} differs from {b}");
    }

    #[test]
    fn raw_draws_are_shared_and_rectangular_shocks_agree() {
        let n = 37_i32;
        let t = 151_i32;
        let rows: Vec<_> = (0..t)
            .map(|j| {
                (0..n)
                    .map(|i| f64::from((j * 47 + i * 53 + j * i * 13) % 128 - 64) / 1024.0)
                    .collect()
            })
            .collect();
        let input = Model::fit(&rows, Representation::Data, 1).unwrap();
        let x: Vec<_> = (0..n).map(|i| f64::from((i * 41) % 133 - 64)).collect();
        let cfg = Config {
            engine: Engine::Asset,
            scenarios: 173,
            batch_size: 128,
            ..config()
        };
        let plan = plan(
            n as usize,
            t as usize,
            Representation::Data,
            &confidence(),
            &cfg,
            false,
            Memory::InferredHistory {
                fitted_model_bytes: input.logical_bytes(),
            },
        )
        .unwrap();
        for (length, mean) in [
            (128, Mean::Estimated),
            (45, Mean::Zero),
            (1, Mean::Estimated),
        ] {
            let projection = || Projection::Asset {
                model: &input,
                exposures: &x,
                mean,
            };
            let student = Some((ChiSquared::new(5.0).unwrap(), 3.0_f64.sqrt()));
            let worker_for = |backend| {
                let kernel = Kernel {
                    projection: projection(),
                    student,
                    backend,
                };
                let mut work = Worker::new(&cfg, &plan, &input, false).unwrap();
                kernel.sample_batch(823, &mut work, length).unwrap();
                work
            };
            let a = worker_for(AssetBackend::Portable);
            let b = worker_for(AssetBackend::Accelerate);
            assert_eq!(
                a.normals.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                b.normals.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
            );
            assert_eq!(
                a.scales.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                b.scales.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
            );
            for (&portable, &fast) in a.shocks.iter().zip(&b.shocks) {
                close(portable, fast);
            }
            for (&portable, &fast) in a.losses.iter().zip(&b.losses) {
                close(portable, fast);
            }
        }
    }

    #[test]
    fn fixed_batch_across_threads_is_bitwise_and_other_batch_within_tolerance() {
        let input = model();
        let levels = confidence();
        let base = Config {
            engine: Engine::Asset,
            distribution: Distribution::StudentT { df: 5.0 },
            scenarios: REDUCTION_CHUNK + 19,
            batch_size: 47,
            ..config()
        };
        let simulate = |cfg, operation| {
            let mut raw = Vec::new();
            let result = run_with_backend(
                &input,
                &X,
                Mean::Estimated,
                &levels,
                20.0,
                &cfg,
                Some(&mut raw),
                operation,
            )
            .unwrap();
            (raw, result)
        };
        let (initial, a) = simulate(base.clone(), AssetBackend::Accelerate);
        let (same, b) = simulate(Config { threads: 2, ..base }, AssetBackend::Accelerate);
        assert_eq!(b.workers, 2);
        assert_eq!(initial, same);
        assert_eq!(result_bits(&a), result_bits(&b));

        for (cfg, backend) in [
            (
                Config {
                    threads: 2,
                    batch_size: 137,
                    ..base
                },
                AssetBackend::Accelerate,
            ),
            (base, AssetBackend::Portable),
        ] {
            let (other, c) = simulate(cfg, backend);
            for (raw, fast) in initial
                .as_chunks::<8>()
                .0
                .iter()
                .zip(other.as_chunks::<8>().0)
            {
                close(f64::from_le_bytes(*raw), f64::from_le_bytes(*fast));
            }
            for (raw, fast) in result_bits(&a).into_iter().zip(result_bits(&c)) {
                close(f64::from_bits(raw), f64::from_bits(fast));
            }
        }

        let invalid_budget = Config {
            engine: Engine::Asset,
            memory_budget_mib: 0,
            ..config()
        };
        let mut out = Vec::new();
        assert_eq!(
            run_accelerate(
                &input,
                &X,
                Mean::Estimated,
                &levels,
                20.0,
                &invalid_budget,
                Some(&mut out)
            )
            .unwrap_err()
            .code,
            7
        );
        assert!(out.is_empty());
    }
}
