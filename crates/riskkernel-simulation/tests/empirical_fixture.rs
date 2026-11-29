use riskkernel_models::{Confidence, empirical};
use riskkernel_simulation::bounded_tail;
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    shape: [usize; 1],
    cases: Vec<Reference>,
}

#[derive(Deserialize)]
struct Reference {
    confidence: String,
    var: f64,
    es_numerator: i64,
    es_denominator: i64,
}

#[test]
fn exact_empirical_tail_matches_independent_fraction_fixture() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("fixtures/signed-losses.json")).unwrap();
    let (binary, remainder) = include_bytes!("fixtures/signed-losses.f64").as_chunks::<8>();
    assert!(remainder.is_empty());
    assert_eq!(binary.len(), fixture.shape[0]);
    let losses: Vec<_> = binary.iter().copied().map(f64::from_le_bytes).collect();
    let levels: Vec<_> = fixture
        .cases
        .iter()
        .map(|record| Confidence::decimal(&record.confidence).unwrap())
        .collect();
    let heap = bounded_tail(&losses, &levels, 20.0).unwrap();
    let sort = empirical(&losses, &levels, 20.0).unwrap();
    for ((actual, full), case) in heap.iter().zip(&sort).zip(&fixture.cases) {
        assert_eq!(actual.tail.var.to_bits(), case.var.to_bits());
        assert_eq!(actual.tail.var.to_bits(), full.tail.var.to_bits());
        assert_eq!(actual.tail.es.to_bits(), full.tail.es.to_bits());
        let exact_es = case.es_numerator as f64 / case.es_denominator as f64;
        // All losses are nonpositive, so |ES| is the weighted absolute tail scale.
        assert!((actual.tail.es - exact_es).abs() <= 1e-12 * exact_es.abs());
    }
}
