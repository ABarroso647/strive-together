use super::{Driver, Persona, Scenario, Sim};

fn demo() -> (Sim, Vec<Persona>) {
    let sim = Sim::demo();
    let cast = sim.cast().to_vec();
    (sim, cast)
}

fn week_in_the_life() -> Box<dyn Driver> {
    let (mut sim, p) = demo();
    let bench = sim
        .log(&p[1], "push", Some("bench.png"))
        .expect("push should post");
    sim.react(&p[2], bench, "🔥");
    sim.react(&p[0], bench, "🔥");
    sim.time(&p[0], "+1d");
    let legs = sim
        .log_with(&p[0], "legs", &[&p[3]], Some("squats.png"))
        .expect("legs should post");
    sim.react(&p[1], legs, "🔥");
    let _ = sim.log_past(&p[4], "pull", 1);
    let _ = sim.log(&p[4], "yoga", None);
    let _ = sim.log(&p[4], "run", None);
    sim.time(&p[0], "+2d");
    let hiit = sim
        .log(&p[2], "hiit", Some("intervals.png"))
        .expect("hiit should post");
    let _ = sim.log(&p[5], "bike", None);
    sim.react(&p[6], hiit, "🔥");
    sim.unreact(&p[6], hiit, "🔥");
    sim.react(&p[3], hiit, "🔥");
    sim.time(&p[0], "+4d");
    Box::new(sim)
}

fn season_end() -> Box<dyn Driver> {
    let (mut sim, p) = demo();
    let rows = sim
        .log(&p[1], "pull", Some("rows.png"))
        .expect("pull should post");
    sim.react(&p[5], rows, "🔥");
    sim.season_end(&p[1]);
    sim.season_end(&p[0]);
    sim.season_list(&p[0]);
    let _ = sim.log(&p[2], "run", None);
    Box::new(sim)
}

fn season_new() -> Box<dyn Driver> {
    let (mut sim, p) = demo();
    sim.season_new(&p[0]);
    sim.season_list(&p[0]);
    let push = sim
        .log(&p[1], "push", Some("incline.png"))
        .expect("push should post");
    sim.react(&p[3], push, "🔥");
    sim.time(&p[0], "+7d");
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
            about: "The admin ends Szn 3: the final week posts and the server goes off-season",
            build: season_end,
        },
        Scenario {
            name: "season-new",
            about: "The admin starts Szn 4 mid-week; the current week carries over into it",
            build: season_new,
        },
    ]
}
