use super::seed::demo_season;
use super::{Driver, Event, Scenario, Sim};

fn demo() -> Sim {
    Sim::new(demo_season(), &["Adam"])
}

fn last_post(events: &[Event]) -> usize {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Post { id, .. } => Some(*id),
            _ => None,
        })
        .expect("scenario step should post")
}

fn week_in_the_life() -> Box<dyn Driver> {
    let mut sim = demo();
    let bench = last_post(&sim.run_line("Marco", "/gym log push image:bench.png"));
    sim.run_line("Jess", &format!("/react 🔥 {}", bench));
    sim.run_line("Adam", &format!("/react 🔥 {}", bench));
    sim.run_line("Adam", "/time +1d");
    let legs = last_post(&sim.run_line("Adam", "/gym log legs user2:Priya image:squats.png"));
    sim.run_line("Marco", &format!("/react 🔥 {}", legs));
    sim.run_line("Tyler", "/gym log yoga");
    sim.run_line("Tyler", "/gym log run");
    sim.run_line("Adam", "/time +2d");
    let hiit = last_post(&sim.run_line("Jess", "/gym log cardio hiit image:intervals.png"));
    sim.run_line("Dani", "/gym log bike");
    sim.run_line("Chris", &format!("/react 🔥 {}", hiit));
    sim.run_line("Chris", &format!("/unreact 🔥 {}", hiit));
    sim.run_line("Priya", &format!("/react 🔥 {}", hiit));
    sim.run_line("Adam", "/time 2026-12-27T12:00");
    Box::new(sim)
}

fn season_end() -> Box<dyn Driver> {
    let mut sim = demo();
    let rows = last_post(&sim.run_line("Marco", "/gym log pull image:rows.png"));
    sim.run_line("Dani", &format!("/react 🔥 {}", rows));
    sim.run_line("Marco", "/gym season end");
    sim.run_line("Adam", "/gym season end");
    sim.run_line("Adam", "/gym season list");
    sim.run_line("Jess", "/gym log run");
    Box::new(sim)
}

fn season_new() -> Box<dyn Driver> {
    let mut sim = demo();
    sim.run_line("Adam", "/gym season new");
    sim.run_line("Adam", "/gym season list");
    let push = last_post(&sim.run_line("Marco", "/gym log push image:incline.png"));
    sim.run_line("Priya", &format!("/react 🔥 {}", push));
    sim.run_line("Adam", "/time 2026-12-27T12:00");
    Box::new(sim)
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario {
            name: "week-in-the-life",
            about: "A week of logs with photos and 🔥 from friends, ending in the Sunday rollover",
            build: week_in_the_life,
        },
        Scenario {
            name: "season-end",
            about: "Adam ends Szn 3: the final week posts and the server goes off-season",
            build: season_end,
        },
        Scenario {
            name: "season-new",
            about: "Adam starts Szn 4 mid-week; the current week carries over into it",
            build: season_new,
        },
    ]
}
