//! Narrow macOS SDK LP64 CBLAS and thread-policy boundary for asset projection.

use riskkernel_core::{Error, Result};
use std::ffi::{c_int, c_uint};

const CBLAS_ROW_MAJOR: c_uint = 101;
const CBLAS_NO_TRANS: c_uint = 111;
const CBLAS_TRANS: c_uint = 112;
const BLAS_SINGLE_THREADED: c_uint = 1;

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn BLASGetThreading() -> c_uint;
    fn BLASSetThreading(policy: c_uint) -> c_int;

    #[link_name = "cblas_dgemm$NEWLAPACK"]
    fn dgemm(
        order: c_uint,
        trans_a: c_uint,
        trans_b: c_uint,
        m: c_int,
        n: c_int,
        k: c_int,
        alpha: f64,
        a: *const f64,
        lda: c_int,
        b: *const f64,
        ldb: c_int,
        beta: f64,
        c: *mut f64,
        ldc: c_int,
    );
}

fn as_dimension(value: usize) -> Result<c_int> {
    if value == 0 {
        return Err(Error::input(
            "Accelerate matrix dimensions must be positive",
        ));
    }
    c_int::try_from(value)
        .map_err(|_| Error::new(7, "Accelerate matrix dimensions exceed LP64 CBLAS limits"))
}

pub(super) fn check_dimensions(
    rows: usize,
    assets: usize,
    observations: usize,
) -> Result<(c_int, c_int, c_int)> {
    Ok((
        as_dimension(rows)?,
        as_dimension(assets)?,
        as_dimension(observations)?,
    ))
}

pub(super) fn project(
    rows: usize,
    assets: usize,
    observations: usize,
    normals: &[f64],
    centered: &[f64],
    output: &mut [f64],
) -> Result<()> {
    let (m, n, k) = check_dimensions(rows, assets, observations)?;
    if rows.checked_mul(observations) != Some(normals.len())
        || assets.checked_mul(observations) != Some(centered.len())
        || rows.checked_mul(assets) != Some(output.len())
    {
        return Err(Error::numerical(
            "Accelerate received a nonconforming matrix buffer",
        ));
    }

    // SAFETY: thread_api.h defines both operations over one thread-local enum.
    // Read and restore the caller's policy on the same worker. There is no
    // callback, task yield or unwinding between setting and restoring it.
    let previous = unsafe { BLASGetThreading() };
    // SAFETY: 1 is the SDK's BLAS_THREADING_SINGLE_THREADED enum value.
    if previous != BLAS_SINGLE_THREADED && unsafe { BLASSetThreading(BLAS_SINGLE_THREADED) } != 0 {
        return Err(Error::numerical(
            "Accelerate could not select single-threaded BLAS",
        ));
    }

    // SAFETY: cblas_new.h uses signed 32-bit dimensions for the $NEWLAPACK
    // LP64 symbol. Physical row-major A is M×K and B is N×K because T×N
    // centered observations have column-major storage. Transposing B gives
    // K×N. Each leading dimension is its physical row width. Exact checked
    // lengths keep all accesses in bounds. The Rust slice lifetimes cover this
    // synchronous call; exclusive output borrows exclude overlap with inputs.
    unsafe {
        dgemm(
            CBLAS_ROW_MAJOR,
            CBLAS_NO_TRANS,
            CBLAS_TRANS,
            m,
            n,
            k,
            1.0,
            normals.as_ptr(),
            k,
            centered.as_ptr(),
            k,
            0.0,
            output.as_mut_ptr(),
            n,
        );
    }

    // SAFETY: previous came from the SDK getter on this thread and is a valid
    // policy on this platform.
    if previous != BLAS_SINGLE_THREADED && unsafe { BLASSetThreading(previous) } != 0 {
        return Err(Error::numerical(
            "Accelerate could not restore the prior BLAS policy",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_dims_before_calling_blas() {
        let mut result = [0.0; 4];
        assert_eq!(
            project(0, 2, 3, &[], &[1.0; 6], &mut result)
                .unwrap_err()
                .code,
            3
        );
        assert_eq!(
            check_dimensions(1, c_int::MAX as usize + 1, 3)
                .unwrap_err()
                .code,
            7
        );
        assert_eq!(
            project(2, 2, 3, &[1.0; 8], &[1.0; 6], &mut result)
                .unwrap_err()
                .code,
            4
        );
    }

    #[test]
    fn rectangular_shape_and_thread_local_policy_restoration() {
        let mut actual = [0.0; 6];
        // SAFETY: this SDK call reads a thread-local enum without arguments.
        let previous = unsafe { BLASGetThreading() };
        project(
            3,
            2,
            4,
            &[
                1.0, 2.0, 3.0, 4.0, 0.0, 1.0, 0.0, -1.0, 2.0, -3.0, 4.0, -5.0,
            ],
            &[1.0, -2.0, 0.0, 3.0, -1.0, 0.0, 2.0, 1.0],
            &mut actual,
        )
        .unwrap();
        assert_eq!(actual, [9.0, 9.0, -5.0, -1.0, -7.0, 1.0]);
        // SAFETY: same read-only SDK call as above.
        assert_eq!(unsafe { BLASGetThreading() }, previous);
    }
}
