use super::{GymCommand, Sim};

impl Sim {
    pub fn log(&mut self, by: usize, activity_type: &str, image: Option<&str>) -> usize {
        self.log_with(by, activity_type, &[], image)
    }

    pub fn log_with(
        &mut self,
        by: usize,
        activity_type: &str,
        others: &[usize],
        image: Option<&str>,
    ) -> usize {
        let user = self.seeded.user_name(by);
        let user_id = self.seeded.user_id(by);
        let mut line = format!("/gym log {}", activity_type);
        for (slot, label) in others.iter().zip(["user2", "user3"]) {
            line.push_str(&format!(" {}:{}", label, self.seeded.user_name(*slot)));
        }
        if let Some(image) = image {
            line.push_str(&format!(" image:{}", image));
        }
        self.command(&user, &line);
        self.execute_gym(
            &user,
            user_id,
            GymCommand::Log {
                activity_type: activity_type.to_string(),
                others: others
                    .iter()
                    .map(|slot| self.seeded.user_id(*slot))
                    .collect(),
                image: image.map(str::to_string),
            },
        );
        self.post_count
    }

    pub fn react(&mut self, by: usize, post_id: usize, emoji: &str) {
        let user = self.seeded.user_name(by);
        let user_id = self.seeded.user_id(by);
        let post = post_id.to_string();
        self.react_command(&user, user_id, &[emoji, &post], true);
    }

    pub fn unreact(&mut self, by: usize, post_id: usize, emoji: &str) {
        let user = self.seeded.user_name(by);
        let user_id = self.seeded.user_id(by);
        let post = post_id.to_string();
        self.react_command(&user, user_id, &[emoji, &post], false);
    }

    pub fn time(&mut self, by: usize, arg: &str) {
        let user = self.seeded.user_name(by);
        self.time_command(&user, Some(arg));
    }

    pub fn season_new(&mut self, by: usize) {
        self.season_command(by, "/gym season new", GymCommand::SeasonNew);
    }

    pub fn season_end(&mut self, by: usize) {
        self.season_command(by, "/gym season end", GymCommand::SeasonEnd);
    }

    pub fn season_list(&mut self, by: usize) {
        self.season_command(by, "/gym season list", GymCommand::SeasonList);
    }

    fn season_command(&mut self, by: usize, line: &str, command: GymCommand) {
        let user = self.seeded.user_name(by);
        let user_id = self.seeded.user_id(by);
        self.command(&user, line);
        self.execute_gym(&user, user_id, command);
    }
}
