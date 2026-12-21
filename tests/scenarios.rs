use gym_tracker_bot::sim::{Event, scenarios};

#[test]
fn scenarios_are_deterministic_and_produce_events() {
    let names: Vec<&str> = scenarios().iter().map(|scenario| scenario.name).collect();
    assert_eq!(names, ["week-in-the-life", "season-end", "season-new"]);

    for scenario in scenarios() {
        let first = (scenario.build)().history().to_vec();
        let second = (scenario.build)().history().to_vec();
        assert_eq!(first, second, "{} is not deterministic", scenario.name);
        assert!(
            first
                .iter()
                .any(|event| matches!(event, Event::Post { .. })),
            "{} posts nothing",
            scenario.name
        );
        assert!(
            first
                .iter()
                .any(|event| matches!(event, Event::Command { .. })),
            "{} runs no commands",
            scenario.name
        );
    }
}
