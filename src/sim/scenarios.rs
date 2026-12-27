use super::{Persona, Scenario, Sim, Vote};
use crate::core::loa::POST_VOTE_LABEL;

fn demo() -> (Sim, Vec<Persona>) {
    let sim = Sim::demo();
    let cast = sim.cast().to_vec();
    (sim, cast)
}

fn week_in_the_life() -> Sim {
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
    sim
}

fn season_end() -> Sim {
    let (mut sim, p) = demo();
    let rows = sim
        .log(&p[1], "pull", Some("rows.png"))
        .expect("pull should post");
    sim.react(&p[5], rows, "🔥");
    sim.season_end(&p[1], true);
    sim.season_end(&p[0], true);
    sim.season_list(&p[0]);
    let _ = sim.log(&p[2], "run", None);
    sim
}

fn season_end_wrapped() -> Sim {
    let (mut sim, p) = demo();
    sim.season_end(&p[0], false);
    let _ = sim.log(&p[2], "run", None);
    sim.time(&p[0], "2026-12-27T12:00");
    sim
}

fn season_new() -> Sim {
    let (mut sim, p) = demo();
    sim.season_new(&p[0], false);
    sim.season_list(&p[0]);
    let push = sim
        .log(&p[1], "push", Some("incline.png"))
        .expect("push should post");
    sim.react(&p[3], push, "🔥");
    sim.time(&p[0], "+7d");
    sim
}

fn season_new_wrapped() -> Sim {
    let (mut sim, p) = demo();
    let push = sim
        .log(&p[1], "push", Some("incline.png"))
        .expect("push should post");
    sim.react(&p[3], push, "🔥");
    sim.season_new(&p[0], true);
    sim.season_list(&p[0]);
    sim.time(&p[0], "2026-12-27T12:00");
    sim
}

fn dispute_vote() -> Sim {
    let (mut sim, p) = demo();

    // Removed early by a majority; P1 owns the workout so their vote is removed.
    let push = sim
        .log(&p[1], "push", Some("bench.png"))
        .expect("push should post");
    sim.react(&p[3], push, "🔥");
    let push_vote = sim.dispute(&p[2], push).expect("push dispute should post");
    sim.vote(&p[1], push_vote, Vote::Yes);
    for voter in [&p[2], &p[3], &p[4], &p[5]] {
        sim.vote(voter, push_vote, Vote::Yes);
    }

    // Kept by a full-turnout tie.
    let pull = sim
        .log(&p[2], "pull", Some("rows.png"))
        .expect("pull should post");
    let pull_vote = sim.dispute(&p[1], pull).expect("pull dispute should post");
    for voter in [&p[1], &p[3], &p[4]] {
        sim.vote(voter, pull_vote, Vote::Yes);
    }
    for voter in [&p[0], &p[5], &p[6]] {
        sim.vote(voter, pull_vote, Vote::No);
    }

    // Left open across the Sunday rollover and settled with the votes cast so far.
    sim.time(&p[0], "2026-12-27T11:00");
    let legs = sim
        .log(&p[3], "legs", Some("squats.png"))
        .expect("legs should post");
    sim.react(&p[4], legs, "🔥");
    let legs_vote = sim.dispute(&p[1], legs).expect("legs dispute should post");
    for (voter, vote) in [(&p[1], Vote::Yes), (&p[2], Vote::Yes), (&p[0], Vote::No)] {
        sim.vote(voter, legs_vote, vote);
    }
    sim.time(&p[0], "2026-12-27T12:30");
    sim
}

fn loa_vote() -> Sim {
    let (mut sim, p) = demo();

    // P1: approved early by a majority.
    let _ = sim
        .log(&p[1], "push", Some("bench.png"))
        .expect("push should post");
    sim.loa_request(&p[1], 1, None).expect("LOA prompt");
    let p1_vote = sim
        .click(&p[1], POST_VOTE_LABEL)
        .expect("LOA vote should post");
    for voter in [&p[0], &p[2], &p[3], &p[4]] {
        sim.vote(voter, p1_vote, Vote::Yes);
    }

    // P2: denied by a full-turnout tie.
    sim.loa_request(&p[2], 1, None).expect("LOA prompt");
    let p2_vote = sim
        .click(&p[2], POST_VOTE_LABEL)
        .expect("LOA vote should post");
    for voter in [&p[0], &p[1], &p[3]] {
        sim.vote(voter, p2_vote, Vote::Yes);
    }
    for voter in [&p[4], &p[5], &p[6]] {
        sim.vote(voter, p2_vote, Vote::No);
    }

    // P3: nobody votes; auto-approved when the deadline passes.
    sim.loa_request(&p[3], 1, None).expect("LOA prompt");
    sim.click(&p[3], POST_VOTE_LABEL)
        .expect("LOA vote should post");
    sim.time(&p[0], "+1d");
    sim.time(&p[0], "+6d");
    sim
}

fn loa_prompt() -> Sim {
    let (mut sim, p) = demo();
    // Both prompts stay open; each is visible only to its requester.
    sim.loa_request(&p[1], 1, None).expect("LOA prompt");
    sim.loa_request(&p[2], 1, Some("2026-12-27"))
        .expect("rollover-day LOA prompt");
    sim
}

fn scenario(name: &'static str, about: &'static str, build: fn() -> Sim) -> Scenario {
    Scenario { name, about, build }
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        scenario(
            "week-in-the-life",
            "A week of logs ending in the Sunday rollover",
            week_in_the_life,
        ),
        scenario(
            "season-end",
            "The admin ends Szn 3 counting the current week: it closes early, then the wrapped posts",
            season_end,
        ),
        scenario(
            "season-end-wrapped",
            "The admin ends Szn 3 at its last completed week: the wrapped posts and the current week is off-season",
            season_end_wrapped,
        ),
        scenario(
            "season-new",
            "The admin starts Szn 4 mid-week; Szn 3's wrapped posts and the current week counts toward Szn 4",
            season_new,
        ),
        scenario(
            "season-new-wrapped",
            "The admin starts Szn 4 counting the current week in Szn 3: it closes early, then the wrapped posts",
            season_new_wrapped,
        ),
        scenario(
            "dispute-vote",
            "Disputes: early majority removal, a tie keeps, an ineligible vote is dropped, and rollover settles what is left",
            dispute_vote,
        ),
        scenario(
            "loa-vote",
            "Leave votes: early approval, a denied tie, an expired auto-approval, and the LOA week in the rollover",
            loa_vote,
        ),
        scenario(
            "loa-prompt",
            "Open leave prompts only their requesters see: Post Vote / Cancel, and a rollover-day choice of weeks (shots: --as NAME)",
            loa_prompt,
        ),
    ]
}
