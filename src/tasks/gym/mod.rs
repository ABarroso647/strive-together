// Gym tracker background tasks
pub mod votes;
pub mod weekly_check;

pub fn start_gym_weekly_check(
    http: std::sync::Arc<poise::serenity_prelude::Http>,
    data: std::sync::Arc<crate::Data>,
) {
    weekly_check::start_weekly_check_task(http.clone(), data.clone());
    votes::start_vote_check_task(http, data);
}
