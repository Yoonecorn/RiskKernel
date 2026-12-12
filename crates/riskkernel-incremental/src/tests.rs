use super::*;
use proptest::{
    prelude::*,
    test_runner::{Config as ProptestConfig, RngSeed},
};
use riskkernel_core::Holding;

fn date(text: &str) -> Date {
    Date::parse(text).unwrap()
}

fn case(representation: Representation, update: ModelUpdate, cadence: usize) -> Engine {
    case_with_rows(
        representation,
        update,
        cadence,
        vec![
            vec![0.01, -0.02, 0.0],
            vec![0.03, 0.025, 0.0],
            vec![-0.02, -0.015, 0.004],
        ],
    )
}

fn case_with_rows(
    representation: Representation,
    update: ModelUpdate,
    cadence: usize,
    rows: Vec<Vec<f64>>,
) -> Engine {
    let universe = vec!["A".into(), "B".into(), "C".into()];
    let holdings = [
        Holding {
            id: "A".into(),
            quantity: 10.0,
            mark: 10.0,
            ticker: None,
            sector: None,
        },
        Holding {
            id: "C".into(),
            quantity: -5.0,
            mark: 10.0,
            ticker: None,
            sector: None,
        },
    ];
    let portfolio =
        Portfolio::new(date("2026-04-05"), 1000.0, Some(950.0), holdings.into()).unwrap();
    let window = rows.len();
    let dates = (0..window)
        .map(|i| date(&format!("2026-04-{:02}", i + 1)))
        .collect();
    Engine::new(
        portfolio,
        universe,
        dates,
        rows,
        Config {
            window,
            representation,
            mean: Mean::Estimated,
            model_update: update,
            rebuild_every: cadence,
        },
    )
    .unwrap()
}

#[test]
fn a_closing_basket_and_subsequent_roll_have_exactly_zero_risk() {
    for representation in [Representation::Dense, Representation::Data] {
        let mut engine = case(representation, ModelUpdate::Rolling, 0);
        engine
            .apply_basket(&[
                Mutation::Mark {
                    id: "A".into(),
                    price: 0.11,
                },
                Mutation::Trade {
                    id: "A".into(),
                    quantity: -10.0,
                    execution: 0.11,
                    fee: 0.0,
                },
                Mutation::Trade {
                    id: "C".into(),
                    quantity: 5.0,
                    execution: 10.0,
                    fee: 0.0,
                },
            ])
            .unwrap();
        let assert_flat = |engine: &Engine| {
            assert!(engine.portfolio().is_flat());
            assert_eq!(engine.exposures(), &[0.0; 3]);
            let moments = engine.moments().unwrap();
            assert_eq!(moments.mean, 0.0);
            assert_eq!(moments.variance, 0.0);
            assert_eq!(moments.gradient, [0.0; 3]);
            assert_eq!(moments.losses, [0.0; 3]);
            engine.reconcile().unwrap();
        };
        assert_flat(&engine);
        let next_date = date("2026-04-06");
        engine
            .apply(&Event {
                sequence: 1,
                date: next_date.clone(),
                action: Action::Observation {
                    date: next_date,
                    values: vec![0.04, -0.025, 0.006],
                },
            })
            .unwrap();
        assert_flat(&engine);
    }
}

#[test]
fn a_basket_preserves_a_nonzero_exposure_lost_from_its_rounded_delta() {
    for representation in [Representation::Dense, Representation::Data] {
        let mut engine = case(representation, ModelUpdate::Static, 0);
        let model_revision = engine.model().revision();
        let applied = engine
            .apply_basket(&[
                Mutation::Mark {
                    id: "A".into(),
                    price: 1e-16,
                },
                Mutation::Trade {
                    id: "C".into(),
                    quantity: 5.0,
                    execution: 10.0,
                    fee: 0.0,
                },
            ])
            .unwrap();
        assert!(applied.rebuild.is_none());
        assert_eq!(engine.model().revision(), model_revision);
        assert_eq!(engine.exposures(), &[1e-15, 0.0, 0.0]);
        let expected = engine
            .model()
            .moments(engine.exposures(), Mean::Estimated)
            .unwrap();
        let actual = engine.moments().unwrap();
        assert!(expected.variance > 0.0);
        assert_eq!(actual.variance, expected.variance);
        assert_eq!(actual.mean, expected.mean);
        assert_eq!(actual.losses, expected.losses);
        engine.reconcile().unwrap();
    }
}

fn portfolio_bits(portfolio: &Portfolio) -> Vec<u64> {
    [
        portfolio.revision,
        portfolio.as_of.ordinal() as u64,
        u64::from(portfolio.cash_inferred),
    ]
    .into_iter()
    .chain(portfolio.ledger_bits())
    .chain(
        portfolio
            .holdings()
            .iter()
            .flat_map(|h| [h.quantity.to_bits(), h.mark.to_bits()]),
    )
    .collect()
}

fn assert_unchanged(engine: &Engine, snapshot: &Engine) {
    assert_eq!(engine.cache.bits(), snapshot.cache.bits());
    assert_eq!(
        portfolio_bits(&engine.portfolio),
        portfolio_bits(&snapshot.portfolio)
    );
    assert_eq!(
        engine
            .exposures
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>(),
        snapshot
            .exposures
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>()
    );
    assert_eq!(engine.last_sequence, snapshot.last_sequence);
    assert_eq!(engine.accepted, snapshot.accepted);
    assert_eq!(engine.covariance_rolled, snapshot.covariance_rolled);
    assert!(Arc::ptr_eq(&engine.model, &snapshot.model));
    assert!(Arc::ptr_eq(&engine.universe, &snapshot.universe));
    assert!(Arc::ptr_eq(
        &engine.holding_assets,
        &snapshot.holding_assets
    ));
    for (a, b) in [
        (&engine.market, &snapshot.market),
        (&engine.fitted, &snapshot.fitted),
    ] {
        assert_eq!(a.len(), b.len());
        assert!(
            a.iter()
                .zip(b)
                .all(|(left, right)| Arc::ptr_eq(left, right))
        );
    }
}

fn apply(engine: &mut Engine, sequence: u64, action: Action) -> Result<Applied> {
    engine.apply(&Event {
        sequence,
        date: date("2026-04-07"),
        action,
    })
}

#[test]
fn clone_is_bitwise_and_negative_nav_keeps_dollar_cache() {
    for representation in [Representation::Dense, Representation::Data] {
        let base = case(representation, ModelUpdate::Static, 10_000);
        let snapshot = base.clone();
        let mut candidate = base.clone();
        assert!(Arc::ptr_eq(base.model(), candidate.model()));
        let prior = candidate.summary().unwrap();
        let raw_losses = candidate
            .losses()
            .unwrap()
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>();
        candidate
            .apply_mutation(&Mutation::CashFlow(-2000.0))
            .unwrap();
        assert_eq!(candidate.portfolio().nav(), -1000.0);
        assert_eq!(
            candidate.summary().unwrap().variance.to_bits(),
            prior.variance.to_bits()
        );
        assert_eq!(
            candidate.summary().unwrap().mean.to_bits(),
            prior.mean.to_bits()
        );
        assert_eq!(
            candidate
                .losses()
                .unwrap()
                .iter()
                .map(|x| x.to_bits())
                .collect::<Vec<_>>(),
            raw_losses
        );
        candidate
            .apply_mutation(&Mutation::Trade {
                id: "A".into(),
                quantity: 0.25,
                execution: 9.0,
                fee: 0.2,
            })
            .unwrap();
        candidate.reconcile().unwrap();
        assert_unchanged(&base, &snapshot);
        let before_rejection = candidate.clone();
        assert_eq!(
            candidate
                .apply_mutation(&Mutation::Mark {
                    id: "B".into(),
                    price: 20.0
                })
                .unwrap_err()
                .code,
            3
        );
        assert_unchanged(&candidate, &before_rejection);
    }
}

#[test]
fn rolling_and_static_use_the_same_window_for_covariance_and_losses() {
    for representation in [Representation::Dense, Representation::Data] {
        for update in [ModelUpdate::Static, ModelUpdate::Rolling] {
            let mut engine = case(representation, update, 4);
            let original = engine.model().clone();
            apply(
                &mut engine,
                1,
                Action::Observation {
                    date: date("2026-04-06"),
                    values: vec![0.04, 0.02, 0.001],
                },
            )
            .unwrap();
            let after_observation = if update == ModelUpdate::Rolling { 2 } else { 1 };
            assert_eq!(engine.model().revision(), after_observation);
            assert_eq!(engine.observed_end(), &date("2026-04-06"));
            assert_eq!(
                engine.history_end(),
                &date(if update == ModelUpdate::Rolling {
                    "2026-04-06"
                } else {
                    "2026-04-03"
                })
            );
            if update == ModelUpdate::Rolling {
                assert!(!Arc::ptr_eq(engine.model(), &original));
                assert_eq!(original.raw_column(0), &[0.01, 0.03, -0.02]);
            }
            engine.reconcile().unwrap();
            apply(
                &mut engine,
                2,
                Action::Portfolio(Mutation::Mark {
                    id: "A".into(),
                    price: 9.0,
                }),
            )
            .unwrap();
            engine.reconcile().unwrap();
            let refreshed = apply(&mut engine, 3, Action::Refresh)
                .unwrap()
                .rebuild
                .unwrap();
            assert!(matches!(refreshed.reason, RebuildReason::ModelRefresh));
            assert_eq!(engine.model().revision(), after_observation + 1);
            assert_eq!(engine.history_end(), &date("2026-04-06"));
            let after_refresh = engine.moments().unwrap();
            let expected_losses = [-2.7, 2.0, -3.55];
            for (actual, expected) in after_refresh.losses.iter().zip(expected_losses) {
                assert!((actual - expected).abs() < 1e-12);
            }
            let before_invalid = engine.clone();
            let invalid = apply(
                &mut engine,
                4,
                Action::Observation {
                    date: date("2026-04-08"),
                    values: vec![0.1, 0.2, 0.3],
                },
            );
            assert_eq!(invalid.unwrap_err().code, 3);
            assert_unchanged(&engine, &before_invalid);
            let accepted =
                apply(&mut engine, 4, Action::Portfolio(Mutation::CashFlow(1.0))).unwrap();
            assert!(matches!(
                accepted.rebuild.unwrap().reason,
                RebuildReason::Cadence
            ));
        }
    }
}

#[test]
fn negative_rolling_diagonal_uses_fresh_centering() {
    let mut engine = case_with_rows(
        Representation::Dense,
        ModelUpdate::Rolling,
        10_000,
        vec![vec![0.01, -0.02, 0.0], vec![0.03, 0.025, 0.0]],
    );
    let applied = apply(
        &mut engine,
        1,
        Action::Observation {
            date: date("2026-04-06"),
            values: vec![0.05, -0.02, 0.02],
        },
    )
    .unwrap();
    assert!(matches!(
        applied.rebuild.unwrap().reason,
        RebuildReason::NegativeDiagonal
    ));
    assert_eq!(engine.model().raw_column(0), &[0.03, 0.05]);
    engine.reconcile().unwrap();
}

#[test]
fn stale_cache_and_material_drift_fail_without_mutation() {
    let mut engine = case(Representation::Dense, ModelUpdate::Static, 1);
    engine.cache.model_revision = 99;
    let saved = engine.clone();
    assert_eq!(engine.summary().unwrap_err().code, 4);
    assert_eq!(engine.losses().unwrap_err().code, 4);
    assert_eq!(engine.moments().unwrap_err().code, 4);
    assert_eq!(engine.reconcile().unwrap_err().code, 4);
    assert_eq!(
        engine
            .apply_mutation(&Mutation::CashFlow(2.0))
            .unwrap_err()
            .code,
        4
    );
    assert_unchanged(&engine, &saved);

    engine.cache.model_revision = engine.model.revision();
    engine.cache.losses.values[0] += 1.0;
    let saved = engine.clone();
    assert_eq!(engine.reconcile().unwrap_err().code, 6);
    assert_eq!(
        engine
            .apply_mutation(&Mutation::CashFlow(2.0))
            .unwrap_err()
            .code,
        6
    );
    assert_unchanged(&engine, &saved);
}

#[test]
fn data_loss_ring_uses_the_correct_time_column_after_many_wraps() {
    let mut engine = case(Representation::Data, ModelUpdate::Rolling, 0);
    for i in 1..=20 {
        let event_date = date(&format!("2026-04-{:02}", 5 + i));
        engine
            .apply(&Event {
                sequence: i * 2 - 1,
                date: event_date.clone(),
                action: Action::Observation {
                    date: event_date.clone(),
                    values: vec![0.01 * i as f64, -0.02, 0.007],
                },
            })
            .unwrap();
        engine
            .apply(&Event {
                sequence: i * 2,
                date: event_date,
                action: Action::Portfolio(Mutation::Trade {
                    id: "A".into(),
                    quantity: -0.13,
                    execution: 10.0,
                    fee: 0.0,
                }),
            })
            .unwrap();
        engine.reconcile().unwrap();
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, rng_seed: RngSeed::Fixed(42), failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn short_generated_event_sequences_match_independent_batch(
        dense in proptest::bool::ANY,
        events in prop::collection::vec((0_u8..8, -2000_i32..2000, 1_i32..2000), 1..20),
    ) {
        let repr = if dense { Representation::Dense } else { Representation::Data };
        let mut engine = case(repr, ModelUpdate::Static, 7);
        for (operation, n, positive) in events {
            let id = if operation % 2 == 0 { "A" } else { "C" };
            let mutation = match operation {
                0 | 1 => Mutation::Trade { id: id.into(), quantity: n as f64 / 100.0, execution: positive as f64 / 15.0, fee: 0.125 },
                2 | 3 => Mutation::Mark { id: id.into(), price: positive as f64 / 100.0 },
                4 => Mutation::CashFlow(n as f64 / 10.0),
                5 => Mutation::Trade { id: "B".into(), quantity: 1.0, execution: 10.0, fee: 0.0 },
                6 => Mutation::Mark { id: id.into(), price: -1.0 },
                _ => Mutation::CashFlow(f64::NAN),
            };
            let before = engine.clone();
            if engine.apply_mutation(&mutation).is_err() {
                assert_unchanged(&engine, &before);
            }
            prop_assert!(engine.reconcile().is_ok());
        }
    }
}

#[test]
fn long_replay_reports_pre_rebuild_drift() {
    const ASSETS: usize = 1000;
    const OBSERVATIONS: usize = 96;
    const EVENTS: u64 = 100_000;
    const CADENCE: usize = 10_000;
    let universe: Vec<_> = (0..ASSETS).map(|i| format!("LONG{i:04}")).collect();
    let holdings = universe
        .iter()
        .enumerate()
        .map(|(i, id)| Holding {
            id: id.clone(),
            quantity: if i.is_multiple_of(3) { -3.0 } else { 1.0 },
            mark: 10.0 + (i % 30) as f64,
            ticker: None,
            sector: None,
        })
        .collect();
    let rows = (0..OBSERVATIONS)
        .map(|j| {
            (0..ASSETS)
                .map(|i| (((i * 823 + j * 353 + i * j * 13) % 1009) as f64 - 505.0) / 50_000.0)
                .collect()
        })
        .collect();
    let dates = (0..OBSERVATIONS)
        .map(|j| date(&format!("2025-{:02}-{:02}", 1 + j / 25, 1 + j % 25)))
        .collect();
    let portfolio = Portfolio::new(date("2025-04-28"), 1_000_000.0, None, holdings).unwrap();
    let mut engine = Engine::new(
        portfolio,
        universe.clone(),
        dates,
        rows,
        Config {
            window: OBSERVATIONS,
            representation: Representation::Dense,
            mean: Mean::Estimated,
            model_update: ModelUpdate::Static,
            rebuild_every: CADENCE,
        },
    )
    .unwrap();
    let mut pre_rebuild = Drift::default();
    let mut rebuild_drift = Drift::default();
    let mut rebuilds = 0;
    let mut observed_checkpoints = Vec::new();
    let observe = |engine: &Engine| {
        let moments = engine.moments().unwrap();
        serde_json::json!({
            "after_sequence": engine.last_sequence(), "cash": engine.portfolio().cash(),
            "nav": engine.portfolio().nav(), "exposure": engine.portfolio().exposure(),
            "mean": moments.mean, "variance": moments.variance, "losses": moments.losses,
        })
    };
    for sequence in 1..=EVENTS {
        if (sequence as usize).is_multiple_of(CADENCE) {
            pre_rebuild.merge(&engine.reconcile().unwrap());
            observed_checkpoints.push(observe(&engine));
        }
        let asset = (sequence as usize * 937 % ASSETS + sequence as usize / 101) % ASSETS;
        let id = universe[asset].clone();
        let mutation = if sequence.is_multiple_of(11) {
            Mutation::CashFlow(-1.05)
        } else if sequence.is_multiple_of(7) {
            Mutation::Mark {
                id,
                price: 14.0 + (sequence % 41) as f64 / 3.0,
            }
        } else {
            let quantity = if sequence % 2 == 0 { 0.03125 } else { -0.05 };
            Mutation::Trade {
                id,
                quantity,
                execution: 17.0,
                fee: 0.001,
            }
        };
        let result = engine
            .apply(&Event {
                sequence,
                date: date("2025-04-28"),
                action: Action::Portfolio(mutation),
            })
            .unwrap();
        if let Some(rebuild) = result.rebuild {
            assert!(matches!(rebuild.reason, RebuildReason::Cadence));
            rebuilds += 1;
            rebuild_drift.merge(&rebuild.drift);
        }
    }
    let final_drift = engine.reconcile().unwrap();
    let final_observed = observe(&engine);
    assert_eq!(engine.last_sequence(), Some(EVENTS));
    assert_eq!(rebuilds, EVENTS as usize / CADENCE);
    let evidence = serde_json::json!({
        "assets": ASSETS, "observations": OBSERVATIONS, "events": EVENTS, "cadence": CADENCE,
        "pre_rebuild_checkpoints": observed_checkpoints.len(), "checkpoint_state": observed_checkpoints, "final_state": final_observed, "rebuilds": rebuilds, "pre_rebuild_drift": pre_rebuild,
        "rebuild_drift": rebuild_drift, "final_drift": final_drift,
    });
    println!("RISK_KERNEL_REPLAY_EVIDENCE={evidence}");
}

#[test]
fn finite_portfolio_can_rebuild_when_the_exposure_delta_overflows() {
    let universe = vec!["A".into()];
    let portfolio = Portfolio::new(
        date("2026-04-05"),
        1e308,
        Some(0.0),
        vec![Holding {
            id: "A".into(),
            quantity: 1.0,
            mark: 1e308,
            ticker: None,
            sector: None,
        }],
    )
    .unwrap();
    let mut engine = Engine::new(
        portfolio,
        universe,
        vec![date("2026-04-01"), date("2026-04-02")],
        vec![vec![0.0], vec![0.0]],
        Config {
            window: 2,
            representation: Representation::Dense,
            mean: Mean::Estimated,
            model_update: ModelUpdate::Static,
            rebuild_every: 0,
        },
    )
    .unwrap();
    let result = engine
        .apply_mutation(&Mutation::Trade {
            id: "A".into(),
            quantity: -2.0,
            execution: 1e307,
            fee: 0.0,
        })
        .unwrap();
    assert!(matches!(
        result.rebuild.unwrap().reason,
        RebuildReason::NonFiniteCandidate
    ));
    assert_eq!(engine.exposures(), &[-1e308]);
    assert_eq!(engine.summary().unwrap().variance, 0.0);
    assert_eq!(engine.portfolio().nav(), -8e307);
    engine.reconcile().unwrap();
}

#[test]
fn rebuilding_rolled_covariance_publishes_a_new_revision() {
    let mut engine = case(Representation::Dense, ModelUpdate::Rolling, 0);
    apply(
        &mut engine,
        1,
        Action::Observation {
            date: date("2026-04-06"),
            values: vec![0.04, 0.02, 0.001],
        },
    )
    .unwrap();
    assert!(engine.covariance_rolled);
    let previous = Arc::clone(engine.model());
    let previous_revision = previous.revision();
    let previous_covariance = previous.covariance_row(0).unwrap().to_vec();
    engine.rebuild().unwrap();
    assert_eq!(engine.model().revision(), previous_revision + 1);
    assert_eq!(previous.revision(), previous_revision);
    assert_eq!(previous.covariance_row(0).unwrap(), previous_covariance);
    assert_eq!(engine.cache.model_revision, engine.model().revision());
    engine.reconcile().unwrap();
}

#[test]
fn basket_updates_cash_in_leg_order_and_risk_at_final_exposures() {
    let legs = [
        Mutation::Mark {
            id: "A".into(),
            price: 12.0,
        },
        Mutation::Trade {
            id: "A".into(),
            quantity: -3.0,
            execution: 11.0,
            fee: 0.25,
        },
        Mutation::Trade {
            id: "C".into(),
            quantity: -2.0,
            execution: 10.0,
            fee: 0.5,
        },
        Mutation::CashFlow(-1200.0),
        Mutation::Mark {
            id: "A".into(),
            price: 15.0,
        },
    ];
    for representation in [Representation::Dense, Representation::Data] {
        let mut grouped = case(representation, ModelUpdate::Rolling, 0);
        apply(
            &mut grouped,
            1,
            Action::Observation {
                date: date("2026-04-06"),
                values: vec![0.04, -0.01, 0.02],
            },
        )
        .unwrap();
        let mut sequential = grouped.clone();
        let base_revision = grouped.portfolio.revision;
        let fitted_model = Arc::clone(grouped.model());
        grouped.apply_basket(&legs).unwrap();
        for leg in &legs {
            sequential.apply_mutation(leg).unwrap();
        }
        assert_eq!(grouped.last_sequence(), Some(1));
        assert_eq!(grouped.portfolio().as_of, sequential.portfolio().as_of);
        assert_eq!(grouped.portfolio().revision, base_revision + 1);
        assert_eq!(
            sequential.portfolio().revision,
            base_revision + legs.len() as u64
        );
        assert_eq!(grouped.accepted, 2);
        assert!(Arc::ptr_eq(grouped.model(), &fitted_model));
        assert_eq!(
            grouped.portfolio().ledger_bits(),
            sequential.portfolio().ledger_bits()
        );
        assert_eq!(
            grouped.portfolio().holdings(),
            sequential.portfolio().holdings()
        );
        assert_eq!(
            (grouped.portfolio().cash(), grouped.portfolio().nav()),
            (-197.75, -162.75)
        );
        assert_eq!(grouped.exposures(), &[105.0, 0.0, -70.0]);
        grouped.reconcile().unwrap();
        let grouped_moments = grouped.moments().unwrap();
        let sequential_moments = sequential.moments().unwrap();
        assert!((grouped_moments.variance - sequential_moments.variance).abs() < 1e-12);
        for (grouped, sequential) in grouped_moments.losses.iter().zip(sequential_moments.losses) {
            assert!((grouped - sequential).abs() < 1e-12);
        }
    }
}

#[test]
fn invalid_basket_is_bitwise_and_cadence_counts_groups() {
    let mut engine = case(Representation::Dense, ModelUpdate::Static, 2);
    let trade = Mutation::Trade {
        id: "A".into(),
        quantity: -1.0,
        execution: 11.0,
        fee: 0.5,
    };
    let cash = Mutation::CashFlow(-40.0);
    let bad = Mutation::Mark {
        id: "B".into(),
        price: 20.0,
    };
    let saved = engine.clone();
    assert_eq!(engine.apply_basket(&[]).unwrap_err().code, 3);
    let error = engine
        .apply_basket(&[trade.clone(), bad, cash.clone()])
        .unwrap_err();
    assert_eq!(error.code, 3);
    assert!(error.message.contains("basket leg 2"));
    assert_unchanged(&engine, &saved);
    assert!(
        engine
            .apply_basket(&[trade.clone(), cash.clone()])
            .unwrap()
            .rebuild
            .is_none()
    );
    assert_eq!(engine.portfolio().revision, 1);

    engine.cache.losses.values[0] += 1.0;
    let divergent = engine.clone();
    assert_eq!(
        engine
            .apply_basket(&[trade.clone(), cash.clone()])
            .unwrap_err()
            .code,
        6
    );
    assert_unchanged(&engine, &divergent);
    engine.cache.losses.values[0] = divergent.cache.losses.values[0] - 1.0;
    let result = engine.apply_basket(&[trade, cash]).unwrap();
    assert!(matches!(
        result.rebuild.unwrap().reason,
        RebuildReason::Cadence
    ));
    assert_eq!(engine.portfolio().revision, 2);
    assert_eq!(engine.accepted, 2);
}

#[test]
fn basket_net_zero_exposure_preserves_risk_bits() {
    let mut engine = case(Representation::Data, ModelUpdate::Static, 0);
    let saved = engine.clone();
    engine
        .apply_basket(&[
            Mutation::Trade {
                id: "A".into(),
                quantity: 1.0,
                execution: 9.0,
                fee: 0.125,
            },
            Mutation::Trade {
                id: "A".into(),
                quantity: -1.0,
                execution: 11.0,
                fee: 0.125,
            },
        ])
        .unwrap();
    assert_eq!(engine.exposures(), saved.exposures());
    assert_eq!(engine.portfolio().nav() - saved.portfolio().nav(), 1.75);
    assert_eq!(&engine.cache.bits()[2..], &saved.cache.bits()[2..]);
    engine.reconcile().unwrap();
}

#[test]
fn overflowing_basket_candidate_refits_before_commit() {
    let universe = vec!["A".into()];
    let holdings = vec![Holding {
        id: "A".into(),
        quantity: 1.0,
        mark: 1e308,
        ticker: None,
        sector: None,
    }];
    let portfolio = Portfolio::new(date("2026-04-05"), 1e308, Some(0.0), holdings).unwrap();
    let mut engine = Engine::new(
        portfolio,
        universe,
        vec![date("2026-04-01"), date("2026-04-02")],
        vec![vec![0.0], vec![0.0]],
        Config {
            window: 2,
            representation: Representation::Dense,
            mean: Mean::Estimated,
            model_update: ModelUpdate::Static,
            rebuild_every: 0,
        },
    )
    .unwrap();
    let result = engine
        .apply_basket(&[
            Mutation::CashFlow(-1e305),
            Mutation::Trade {
                id: "A".into(),
                quantity: -2.0,
                execution: 1e307,
                fee: 0.0,
            },
        ])
        .unwrap();
    assert!(matches!(
        result.rebuild.unwrap().reason,
        RebuildReason::NonFiniteCandidate
    ));
    assert_eq!(engine.exposures(), &[-1e308]);
    assert_eq!(engine.summary().unwrap().variance, 0.0);
    assert_eq!(engine.portfolio().revision, 1);
    engine.reconcile().unwrap();
}
