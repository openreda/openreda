//! Integrals over short pieces of smooth functions.

pub(super) struct Gauss;

/// Where the rule of eight looks, either way from the middle, and what each is worth.
const EIGHT: [(f64, f64); 4] = [
    (0.183_434_642_495_649_8, 0.362_683_783_378_362),
    (0.525_532_409_916_329, 0.313_706_645_877_887_3),
    (0.796_666_477_413_626_7, 0.222_381_034_453_374_48),
    (0.960_289_856_497_536_3, 0.101_228_536_290_376_26),
];

impl Gauss {
    /// The integral of `f` from `a` to `b` by Gauss's rule of eight on each piece.
    pub fn over(a: f64, b: f64, pieces: usize, f: impl Fn(f64) -> f64) -> f64 {
        let half = (b - a) / pieces as f64 / 2.0;
        let mut sum = 0.0;
        for i in 0..pieces {
            let middle = a + half * (2 * i + 1) as f64;
            for (at, weight) in EIGHT {
                sum += weight * (f(middle - half * at) + f(middle + half * at));
            }
        }
        sum * half
    }
}
