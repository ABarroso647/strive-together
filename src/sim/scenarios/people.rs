use crate::sim::Sim;
use crate::sim::seed::demo_season;

pub(super) const ADMIN: usize = 0;
pub(super) const P1: usize = 1;
pub(super) const P2: usize = 2;
pub(super) const P3: usize = 3;
pub(super) const P4: usize = 4;
pub(super) const P5: usize = 5;
pub(super) const P6: usize = 6;

pub(super) fn demo() -> Sim {
    let seeded = demo_season();
    let admin = seeded.user_name(ADMIN);
    Sim::new(seeded, &[&admin])
}
