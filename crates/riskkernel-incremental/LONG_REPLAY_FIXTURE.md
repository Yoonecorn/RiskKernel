# Long replay fixture

Use this input recipe to verify the incremental engine with a separately authored accounting and batch risk reference. All dollar and return formulas use the real-valued decimal inputs below. Array indices start at zero. Integer divisions truncate.

- The universe is assets `LONG0000` through `LONG0999`, already in canonical order.
- Asset i starts with mark `10 + (i mod 30)` and quantity −3 if i is a multiple of 3, or +1 otherwise.
- Import NAV is 1,000,000 USD on 2025-04-28. Infer initial cash as NAV minus the initial signed market value of all holdings.
- The market has 96 observations. Row j has year 2025, month `1 + floor(j/25)`, day `1 + (j mod 25)`. The return for row j, asset i is `(((823*i + 353*j + 13*i*j) mod 1009) - 505) / 50000`.
- Use all 96 returns in a static sample covariance model with estimated location. Exposures are USD. Losses are signed as negative P&L.
- Sequences s run from 1 through 100,000. Every event is dated 2025-04-28. For an instrument-specific event the asset index is `(((s*937) mod 1000) + floor(s/101)) mod 1000`.
- If s is a multiple of 11, apply a cash flow of −1.05 USD. Otherwise, if s is a multiple of 7, change the asset mark to `14 + (s mod 41)/3`. Otherwise trade +0.03125 shares on even sequences or −0.05 shares on odd ones, at execution price 17 USD and fee 0.001 USD. Trades keep the current mark.
- Rebuild every 10,000 accepted events. The checkpoint called `after_sequence: 9999` is directly before the first rebuild, and likewise for 19999 through 99999. The final state follows sequence 100000.

Run the release fixture and extract its JSON evidence from the indicated line.

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$PWD/target"
cargo test --offline --locked --release -p riskkernel-incremental \
  long_replay_reports_pre_rebuild_drift -- --nocapture \
  | sed -n 's/^RISK_KERNEL_REPLAY_EVIDENCE=//p'
```

The evidence contains chronological signed losses, mean and variance, cash and NAV, and dollar exposure totals in `checkpoint_state` and `final_state`. Drift fields are aggregate comparisons against the Rust batch path. They are distinct from an independent Python replay. Small differences between exact decimal marks and the binary64 inputs should be assessed with the frozen tolerances and appropriate absolute-product scales.
