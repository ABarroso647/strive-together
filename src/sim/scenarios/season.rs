use super::people::{ADMIN, P1, P2, P3, P5, demo};
use crate::sim::{Driver, Scenario};

fn season_end() -> Box<dyn Driver> {
    let mut sim = demo();
    let rows = sim.log(P1, "pull", Some("rows.png"));
    sim.react(P5, rows, "🔥");
    sim.season_end(P1);
    sim.season_end(ADMIN);
    sim.season_list(ADMIN);
    sim.log(P2, "run", None);
    Box::new(sim)
}

fn season_new() -> Box<dyn Driver> {
    let mut sim = demo();
    sim.season_new(ADMIN);
    sim.season_list(ADMIN);
    let push = sim.log(P1, "push", Some("incline.png"));
    sim.react(P3, push, "🔥");
    sim.time(ADMIN, "+7d");
    Box::new(sim)
}

pub(super) fn end() -> Scenario {
    Scenario {
        name: "season-end",
        about: "The admin ends Szn 3: the final week posts and the server goes off-season",
        build: season_end,
    }
}

pub(super) fn new() -> Scenario {
    Scenario {
        name: "season-new",
        about: "The admin starts Szn 4 mid-week; the current week carries over into it",
        build: season_new,
    }
}
