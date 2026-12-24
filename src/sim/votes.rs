use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chrono::{DateTime, Utc};

use super::{Event, MESSAGE_ID_BASE, Reaction, Sim};
use crate::Error;
use crate::core::Post;
use crate::core::vote::VOTE_EMOJIS;
use crate::db::gym::models::{MessageRef, VoteRecord};
use crate::db::gym::queries;
use crate::tasks::gym::votes::{self, ReactionChange, Tally, VoteIo, close_open_disputes};
use crate::util::time::format_datetime;

const BOT_USER_ID: u64 = 0;

pub(super) struct SimVoteIo<'a> {
    reactions: &'a Mutex<HashSet<Reaction>>,
    announced: Mutex<Vec<String>>,
    removed: Mutex<Vec<Reaction>>,
}

pub(super) struct VoteOutput {
    pub removed: Vec<Reaction>,
    pub announced: Vec<String>,
}

impl<'a> SimVoteIo<'a> {
    fn new(reactions: &'a Mutex<HashSet<Reaction>>) -> Self {
        Self {
            reactions,
            announced: Mutex::new(Vec::new()),
            removed: Mutex::new(Vec::new()),
        }
    }

    fn finish(&self) -> VoteOutput {
        VoteOutput {
            removed: std::mem::take(&mut *self.removed.lock().unwrap()),
            announced: std::mem::take(&mut *self.announced.lock().unwrap()),
        }
    }
}

impl VoteIo for SimVoteIo<'_> {
    fn tally<'a>(
        &'a self,
        vote: &'a VoteRecord,
        voters: &'a [u64],
    ) -> Pin<Box<dyn Future<Output = Tally> + Send + 'a>> {
        let reactions = self.reactions;
        let post_id = vote.message_id.and_then(post_id_of);
        Box::pin(async move {
            let Some(post_id) = post_id else {
                return Tally::default();
            };
            let reactions = reactions.lock().unwrap();
            let picked = |emoji: &str| {
                reactions
                    .iter()
                    .filter(|r| r.post_id == post_id && r.emoji == emoji)
                    .map(|r| r.user_id)
                    .collect::<HashSet<u64>>()
            };
            Tally::count(&picked(VOTE_EMOJIS[0]), &picked(VOTE_EMOJIS[1]), voters)
        })
    }

    fn announce<'a>(
        &'a self,
        _vote: &'a VoteRecord,
        reply: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
        Box::pin(async move {
            self.announced.lock().unwrap().push(reply);
            Ok(())
        })
    }

    fn remove_user_reaction<'a>(
        &'a self,
        message: MessageRef,
        user_id: u64,
        emoji: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(post_id) = post_id_of(message.message_id) {
                let key = Reaction {
                    post_id,
                    user_id,
                    emoji: emoji.to_string(),
                };
                if self.reactions.lock().unwrap().remove(&key) {
                    self.removed.lock().unwrap().push(key);
                }
            }
            Ok(())
        })
    }
}

fn post_id_of(message_id: u64) -> Option<usize> {
    message_id
        .checked_sub(MESSAGE_ID_BASE)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|id| *id > 0)
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        std::thread::yield_now();
    }
}

pub(super) fn handle_reaction(
    sim: &mut Sim,
    user_id: u64,
    message_id: u64,
    emoji: &str,
    change: ReactionChange,
) -> Result<(), Error> {
    let (result, output) = {
        let io = SimVoteIo::new(&sim.reactions);
        let result = block_on(votes::handle_vote_reaction_with(
            &sim.seeded.db,
            BOT_USER_ID,
            message_id,
            user_id,
            emoji,
            change,
            &io,
        ));
        (result, io.finish())
    };
    sim.emit_vote_output(output);
    result
}

pub(super) fn close_disputes(sim: &mut Sim, guild_id: u64) -> Result<(), Error> {
    let (result, output) = {
        let io = SimVoteIo::new(&sim.reactions);
        let result = block_on(close_open_disputes(&sim.seeded.db, guild_id, &io));
        (result, io.finish())
    };
    sim.emit_vote_output(output);
    result
}

pub(super) fn close_expired(sim: &mut Sim, at: DateTime<Utc>) -> Result<(), Error> {
    let votes = {
        let conn = sim.seeded.db.conn();
        queries::get_expired_pending_votes(&conn, &format_datetime(&at))?
    };
    for vote in votes {
        let (result, output) = {
            let io = SimVoteIo::new(&sim.reactions);
            let result = block_on(votes::close_vote_with(&sim.seeded.db, &vote, &io));
            (result, io.finish())
        };
        sim.emit_vote_output(output);
        result?;
    }
    Ok(())
}

impl Sim {
    fn emit_vote_output(&mut self, output: VoteOutput) {
        for reaction in output.removed {
            let user = self.user_name(reaction.user_id);
            self.history.push(Event::Reaction {
                user,
                emoji: reaction.emoji,
                post_id: reaction.post_id,
                added: false,
            });
        }
        for text in output.announced {
            self.post(Post::text(text));
        }
    }

    fn user_name(&self, user_id: u64) -> String {
        self.seeded
            .personas
            .iter()
            .find(|persona| persona.user_id() == user_id)
            .map(|persona| persona.name().to_string())
            .unwrap_or_else(|| format!("User {user_id}"))
    }
}
