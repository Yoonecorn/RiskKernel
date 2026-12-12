# RiskKernel changelog

## 1.0.1 (2026-12-12)

This first tagged release corrects portfolio replay and input handling in the original 1.0.0 source distribution.

### Portfolio calculations

- Closing the last position now clears exposure and risk, including after a basket of trades.
- A small remaining position retains its risk when floating-point rounding makes the change look like a full close. The engine recalculates from the updated exposures in that case.

### Input handling and reproducibility

- Named outputs and exported losses cannot overwrite consumed inputs, including through Unix hard links, even with `--force`.
- Input sizes and optional SHA-256 hashes reflect the bytes read by the parser, including streamed inputs. JSONL replay records them in its completion summary.
- Portfolio and market manifest JSON must be objects with recognized, unique keys. Correct previously accepted malformed files before running this version.
- Builds from Git record the source revision. For archived source, see the [build guide](docs/build-and-verify.md) for how to supply the revision.
- Restored the scripts for independent statistical checks of scalar and Apple Accelerate simulations.

## 1.0.0 (2026-11-29)

The [original source distribution](https://github.com/Yoonecorn/RiskKernel/commit/9e4bac920a39f9225c9a6a208402d4d777bf41a3) included the Rust command-line tools and libraries, the Python Unified Macro Workbench, synthetic examples and the user manual.
