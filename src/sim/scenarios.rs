use super::{Driver, Event, Scenario, Sim};

fn demo() -> (Sim, Vec<String>) {
    let sim = Sim::demo();
    let names = sim.users();
    (sim, names)
}

fn run(sim: &mut Sim, user: &str, line: &str) -> Vec<Event> {
    sim.run_line(user, line)
}

fn log(sim: &mut Sim, user: &str, line: &str) -> usize {
    run(sim, user, &format!("/gym log {line}"))
        .iter()
        .find_map(|event| match event {
            Event::Post { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap_or(0)
}

fn react(sim: &mut Sim, user: &str, post_id: usize, emoji: &str) {
    if post_id > 0 {
        run(sim, user, &format!("/react {emoji} {post_id}"));
    }
}

fn week_in_the_life() -> Box<dyn Driver> {
    let (mut sim, n) = demo();
    let bench = log(&mut sim, &n[1], "push image:bench.png");
    react(&mut sim, &n[2], bench, "🔥");
    react(&mut sim, &n[0], bench, "🔥");
    run(&mut sim, &n[0], "/time +1d");
    let legs = log(
        &mut sim,
        &n[0],
        &format!("legs user2:{} image:squats.png", n[3]),
    );
    react(&mut sim, &n[1], legs, "🔥");
    run(&mut sim, &n[4], "/gym log_past pull 1");
    log(&mut sim, &n[4], "yoga");
    log(&mut sim, &n[4], "run");
    run(&mut sim, &n[0], "/time +2d");
    let hiit = log(&mut sim, &n[2], "hiit image:intervals.png");
    log(&mut sim, &n[5], "bike");
    react(&mut sim, &n[6], hiit, "🔥");
    run(&mut sim, &n[6], &format!("/unreact 🔥 {hiit}"));
    react(&mut sim, &n[3], hiit, "🔥");
    run(&mut sim, &n[0], "/time +4d");
    Box::new(sim)
}

fn season_end() -> Box<dyn Driver> {
    let (mut sim, n) = demo();
    let rows = log(&mut sim, &n[1], "pull image:rows.png");
    react(&mut sim, &n[5], rows, "🔥");
    run(&mut sim, &n[1], "/gym season end");
    run(&mut sim, &n[0], "/gym season end");
    run(&mut sim, &n[0], "/gym season list");
    log(&mut sim, &n[2], "run");
    Box::new(sim)
}

fn season_new() -> Box<dyn Driver> {
    let (mut sim, n) = demo();
    run(&mut sim, &n[0], "/gym season new");
    run(&mut sim, &n[0], "/gym season list");
    let push = log(&mut sim, &n[1], "push image:incline.png");
    react(&mut sim, &n[3], push, "🔥");
    run(&mut sim, &n[0], "/time +7d");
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
