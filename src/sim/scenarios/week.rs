use super::people::{ADMIN, P1, P2, P3, P4, P5, P6, demo};
use crate::sim::{Driver, Scenario};

fn week_in_the_life() -> Box<dyn Driver> {
    let mut sim = demo();
    let bench = sim.log(P1, "push", Some("bench.png"));
    sim.react(P2, bench, "🔥");
    sim.react(ADMIN, bench, "🔥");
    sim.time(ADMIN, "+1d");
    let legs = sim.log_with(ADMIN, "legs", &[P3], Some("squats.png"));
    sim.react(P1, legs, "🔥");
    sim.log(P4, "yoga", None);
    sim.log(P4, "run", None);
    sim.time(ADMIN, "+2d");
    let hiit = sim.log(P2, "hiit", Some("intervals.png"));
    sim.log(P5, "bike", None);
    sim.react(P6, hiit, "🔥");
    sim.unreact(P6, hiit, "🔥");
    sim.react(P3, hiit, "🔥");
    sim.time(ADMIN, "+4d");
    Box::new(sim)
}

pub(super) fn scenario() -> Scenario {
    Scenario {
        name: "week-in-the-life",
        about: "A week of logs with photos and 🔥 from friends, ending in the Sunday rollover",
        build: week_in_the_life,
    }
}
