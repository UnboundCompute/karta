//! The random numbers of a step that may run again. It draws the same ones each time, or it
//! would do something else than what the other database has answered.

use aws_lc_rs::{digest, rand};

/// They all come from one seed, so a step that draws many needs no more memory.
#[derive(Default)]
pub(super) struct Dice {
    seed: Option<[u8; 32]>,
    drawn: u64,
}

impl Dice {
    /// The same numbers from the start.
    pub fn again(&self) -> Dice {
        Dice {
            seed: self.seed,
            drawn: 0,
        }
    }

    /// 120 random bits, or `None` if the system has none.
    pub fn draw(&mut self) -> Option<u128> {
        let seed = match self.seed {
            Some(seed) => seed,
            None => {
                let mut new = [0; 32];
                rand::fill(&mut new).ok()?;
                *self.seed.insert(new)
            }
        };
        let mut all = digest::Context::new(&digest::SHA256);
        all.update(&seed);
        all.update(&self.drawn.to_le_bytes());
        self.drawn += 1;
        let all = all.finish();
        Some(
            all.as_ref()
                .iter()
                .take(15)
                .fold(0, |n, b| n << 8 | u128::from(*b)),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::steps::{Key, Steps, Whose};

    #[test]
    fn a_step_that_runs_again_draws_the_same_numbers_at_the_same_time() {
        let (mut steps, mut lines) = (Steps::default(), BTreeMap::new());
        let key = Key::new("work", 1);
        let mut runs = Vec::new();
        for now in [10, 20] {
            assert!(steps.begin(&mut lines, &key, now));
            let step = steps.now.as_mut().unwrap();
            runs.push((step.now, step.dice.draw(), step.dice.draw()));
            steps.put_aside(&mut lines, Whose::of(1));
            steps.look(&mut lines);
        }
        assert_eq!(runs[0], runs[1]);
        assert_ne!(runs[0].1, runs[0].2);

        assert!(steps.begin(&mut lines, &Key::new("work", 2), 30));
        assert_ne!(steps.now.unwrap().dice.draw(), runs[0].1);
    }
}
