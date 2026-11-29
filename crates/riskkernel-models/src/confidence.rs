use riskkernel_core::{Error, Result};

#[derive(Clone, Debug)]
enum Ratio {
    Decimal(Vec<u8>),
    Binary { significand: u64, shift: u32 },
}

#[derive(Clone, Debug)]
pub struct Confidence {
    pub label: String,
    value: f64,
    ratio: Ratio,
}

#[derive(Clone, Copy, Debug)]
pub struct Rank {
    pub var_index: usize,
    pub es_index: usize,
    pub first_weight: f64,
    pub tail_mass: f64,
}

impl Confidence {
    pub fn decimal(text: &str) -> Result<Self> {
        let invalid = || {
            Error::input(format!(
                "invalid confidence {text:?}; expected a decimal in (0, 1)"
            ))
        };
        let (whole, fraction) = text.split_once('.').ok_or_else(invalid)?;
        if (whole != "0" && !whole.is_empty())
            || fraction.is_empty()
            || !fraction.bytes().all(|digit| digit.is_ascii_digit())
        {
            return Err(invalid());
        }
        let fraction = fraction.trim_end_matches('0');
        if fraction.is_empty() {
            return Err(invalid());
        }
        let value: f64 = text.parse().map_err(|_| invalid())?;
        Ok(Self {
            label: text.into(),
            value,
            ratio: Ratio::Decimal(fraction.bytes().map(|digit| digit - b'0').collect()),
        })
    }

    pub fn binary(value: f64) -> Result<Self> {
        if !(value > 0.0 && value < 1.0) {
            return Err(Error::input("confidence must be finite and in (0, 1)"));
        }
        let bits = value.to_bits();
        let exponent = (bits >> 52) as u32;
        let fraction = bits & ((1_u64 << 52) - 1);
        let (significand, shift) = if exponent == 0 {
            (fraction, 1074)
        } else {
            (fraction | (1_u64 << 52), 1075 - exponent)
        };
        Ok(Self {
            label: value.to_string(),
            value,
            ratio: Ratio::Binary { significand, shift },
        })
    }

    pub fn cli(text: &str) -> Result<Self> {
        let confidence = Self::decimal(text)?;
        let Ratio::Decimal(digits) = &confidence.ratio else {
            unreachable!()
        };
        if digits[0] < 5 || (digits.as_slice() > &[9, 9, 9, 9] && digits.starts_with(&[9, 9, 9, 9]))
        {
            return Err(Error::input(
                "CLI confidence must be between 0.5 and 0.9999 inclusive",
            ));
        }
        Ok(confidence)
    }

    pub fn value(&self) -> f64 {
        self.value
    }

    pub(crate) fn upper_half(&self) -> bool {
        match &self.ratio {
            Ratio::Decimal(digits) => digits[0] >= 5,
            Ratio::Binary { .. } => self.value >= 0.5,
        }
    }

    pub(crate) fn centered_probability(&self) -> f64 {
        if let Ratio::Decimal(digits) = &self.ratio {
            match digits[0] {
                4 => {
                    return 0.2
                        * digits[1..]
                            .iter()
                            .rev()
                            .fold(1.0, |value, &digit| (value + f64::from(9 - digit)) / 10.0);
                }
                5 => {
                    return 0.2
                        * digits[1..]
                            .iter()
                            .rev()
                            .fold(0.0, |value, &digit| (value + f64::from(digit)) / 10.0);
                }
                _ => {}
            }
        }
        (2.0 * (self.value - 0.5)).abs()
    }

    pub fn survival(&self) -> f64 {
        self.rank(1).tail_mass
    }

    pub fn rank(&self, count: usize) -> Rank {
        assert!(count > 0);
        let (floor, fraction_nonzero, complement) = match &self.ratio {
            Ratio::Decimal(digits) if digits.len() <= 19 => {
                let numerator = digits
                    .iter()
                    .fold(0_u128, |a, &digit| 10 * a + u128::from(digit));
                let denominator = 10_u128.pow(digits.len() as u32);
                let product = numerator * count as u128;
                let remainder = product % denominator;
                (
                    (product / denominator) as usize,
                    remainder != 0,
                    (denominator - remainder) as f64 / denominator as f64,
                )
            }
            Ratio::Decimal(digits) => {
                // Decimal long multiplication keeps the quotient exact even when the full product
                // cannot fit in u128. Convert the decimal complement of the remainder separately.
                let mut carry = 0_u128;
                let mut remainders = Vec::with_capacity(digits.len());
                for &digit in digits.iter().rev() {
                    let product = carry + u128::from(digit) * count as u128;
                    remainders.push((product % 10) as u8);
                    carry = product / 10;
                }
                let mut borrow = 0;
                let mut fraction_nonzero = false;
                for digit in &mut remainders {
                    fraction_nonzero |= *digit != 0;
                    let term = *digit + borrow;
                    *digit = (10 - term) % 10;
                    borrow = u8::from(term != 0);
                }
                let complement = if fraction_nonzero {
                    remainders
                        .iter()
                        .fold(0.0, |value, &digit| (value + f64::from(digit)) / 10.0)
                } else {
                    1.0
                };
                (carry as usize, fraction_nonzero, complement)
            }
            Ratio::Binary { significand, shift } => {
                let product = u128::from(*significand) * count as u128;
                if *shift >= 128 {
                    (
                        0,
                        true,
                        1.0 - (product as f64) * 2.0_f64.powi(-(*shift as i32)),
                    )
                } else {
                    let denominator = 1_u128 << shift;
                    let rest = product & (denominator - 1);
                    (
                        (product >> shift) as usize,
                        rest != 0,
                        (denominator - rest) as f64 / denominator as f64,
                    )
                }
            }
        };
        let var_index = if fraction_nonzero { floor } else { floor - 1 };
        Rank {
            var_index,
            es_index: floor,
            first_weight: complement,
            tail_mass: (count - floor - 1) as f64 + complement,
        }
    }
}
