# RiskKernel mathematical conventions

P0 measures one-day USD risk of a linear long/short equities and ETF portfolio. Work in binary64. Sort instrument identifiers by UTF-8 bytes. Market history determines membership. Histories are strictly complete and date-aligned. Marks are current USD prices. History uses simple adjusted-close returns. Return observations dated D may first become known at the close of D.

## Accounting and exposure

Signed dollar exposure is xᵢ = qᵢpᵢ. Long is Σ max(xᵢ,0), short is Σ max(−xᵢ,0), gross is long + short, net is the compensated signed sum mathematically equal to long − short. NAV is cash + net. For fractions, divide by current positive NAV. If import supplies cash, reject a NAV difference above max(0.005 USD, 1e−10(|cash|+gross)). Infer omitted cash from the supplied NAV minus net. Import NAV must be positive.

A trade changes quantity by Δq and cash by −Δq·p_exec − fee, leaving the mark unchanged. A mark changes the price only. Cash flows change cash only. Sum the cash ledger with Neumaier compensation. Exact reference accounting uses Decimal from input strings. If a later NAV is nonpositive, keep the event and report dollar measures while NAV-normalized values become null. When every position quantity is zero, exposures and dollar risk are zero, NAV equals cash, and portfolio-level risk ratios and risk contributions are undefined.

## Sample model

For T ≥ 2 aligned observations, the fitted average μ is the row average. Center first, then form Σ = R_cᵀR_c/(T−1). The Gram construction needs no PSD repair and admits rank below N. Dense storage computes one triangle and mirrors. The data representation computes projections with R_c. Signed loss is −rᵀx. Loss mean m is −μᵀx or zero under the explicit zero-mean parametric convention. Historical losses use R without centering. Dollar variance v is xᵀΣx or equivalently the sample variance of historical losses. Dollar volatility σ = √v. Daily NAV-relative volatility is σ/V. Annualized volatility multiplies by the square root of the annualization factor. Annualization does not apply to VaR or ES.

For σ > 0, g = Σx, marginal volatility contribution is gᵢ/σ in risk USD per exposure USD, dollar contribution is xᵢgᵢ/σ, and the dollar contributions sum to σ. Divide dollar contributions by NAV for NAV fractions or σ for risk shares. At zero volatility all contributions are undefined.

For confidence α, z = Φ⁻¹(α). Gaussian VaR is m + σz and ES is m + σφ(z)/(1−α). When σ is zero both equal m. Library confidence is in (0,1), CLI confidence is in [0.5,0.9999]. Below VaR confidence 0.5 a reported signed loss can still be negative. VaR and ES are signed loss amounts at every confidence.

## Empirical tail

Sort finite losses ascending as L₍₁₎,…,L₍ₛ₎. Compute q = αS exactly, k = floor(q), f = q − k. VaR is L₍ceil(q)₎. ES is ((1−f)L₍ₖ₊₁₎ + Σ L₍ⱼ₎ for j ≥ k+2)/(S−q). If f = 0, VaR and the smallest ES loss have different ranks. Use the exact decimal ratio for CLI confidences and the exact binary ratio for float callers. Use ascending Neumaier summation for the weighted ES. Report S, S(1−α), S−k, and warn when S(1−α) < 20 by default. A single loss is both VaR and ES.

## State and rolling fits

A fixed-model exposure delta δ at i advances g by δΣ[:,i], variance by 2δgᵢ+δ²Σᵢᵢ and historical losses by −δR[:,i]. An equivalent data matrix update advances the chronological loss vector and computes its sample variance. NAV-only updates leave the raw risk state unchanged. Reconcile against a batch recomputation. Compare on absolute sums of products as forward-error scales. The default rebuild cadence is 10,000 accepted mutations. Reject material drift.

Rolling replacement removes the oldest observation r from mean μ and scatter M2, then adds the newest one. Removal uses d=r−μ, μ′=μ−d/(n−1), M2′=M2−(n/(n−1))ddᵀ. Addition uses d=r−μ, μ′=μ+d/(n+1), M2′=M2+(n/(n+1))ddᵀ. Refit immediately on a negative diagonal. Static mode only replaces the fitted window on a refresh event. Both the historical and sample covariance calculation use the same fitted window.

## Simulation

Gaussian scalar losses are m+σZ. Student-t scalar losses are m+σZ√((ν−2)/U), with independent standard normal Z and χ²_ν U. ν is finite and greater than two. ν defaults to 5. For asset shocks use r = μ + (R_cᵀz)/√(T−1), multiplying the centered shock by √((ν−2)/U) for Student-t. The zero-mean convention omits the location term. One U is shared by all asset coordinates in a scenario. Asset loss is −rᵀx. The model covariance is Σ. Analytic Student-t uses a = t⁻¹_ν(α), s = √(v(ν−2)/ν), VaR = m+sa, ES = m+s(ν+a²)/(ν−1)·f_ν(a)/(1−α). For variance zero scalar losses are constant and draw nothing. Student-t fourth moments require ν>4.

## Fixture anchors

- x=(100,−50), μ=0, Σ=((0.04,0.01),(0.01,0.09)). Gross is 150, net is 50, g=(3.5,−3.5), v=525, dollar contributions are (350,175)/√525.
- Losses 1 through 100 at 0.99 have VaR 99 and ES 100. At 0.995 both are 100. At 0.975 VaR is 98, ES is (0.5·98+99+100)/2.5.
- With S=100 and α=0.57, VaR is at rank 57. With S=2150 and α=0.94, VaR is at rank 2021.
- The return variance identity, sample singularity, signed short losses, accounting away from the mark and a cash-only portfolio require independent fixtures.
