use riskkernel_models::{Confidence, gaussian};

#[test]
fn quantiles_follow_high_precision_reference() {
    for line in include_str!("../../../datasets/gaussian-quantiles.csv")
        .lines()
        .skip(1)
    {
        let fields: Vec<_> = line.split(',').collect();
        let confidence = Confidence::cli(fields[0]).unwrap();
        let obtained = gaussian(0.0, 1.0, &confidence).unwrap();
        for (actual, expected) in [obtained.var, obtained.es].into_iter().zip(&fields[1..]) {
            let expected: f64 = expected.parse().unwrap();
            assert!(
                (actual - expected).abs() <= 1e-13 * expected.abs(),
                "{line}, actual={actual:.17}"
            );
        }
    }
}

#[test]
fn library_quantiles_preserve_signed_centering_and_subnormal_probability() {
    for line in include_str!("../../../datasets/gaussian-library-quantiles.csv")
        .lines()
        .skip(1)
    {
        let fields: Vec<_> = line.split(',').collect();
        let confidence = match fields[0] {
            "decimal" => Confidence::decimal(fields[1]).unwrap(),
            "binary" => Confidence::binary(f64::from_bits(fields[1].parse().unwrap())).unwrap(),
            _ => unreachable!(),
        };
        let actual = gaussian(0.0, 1.0, &confidence).unwrap().var;
        let expected: f64 = fields[2].parse().unwrap();
        assert!(
            (actual - expected).abs() <= 1e-13 * expected.abs(),
            "{line}, actual={actual:.17}"
        );
    }
    assert!(gaussian(0.0, -1.0, &Confidence::binary(0.99).unwrap()).is_err());
}
