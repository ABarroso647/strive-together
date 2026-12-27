use std::collections::HashSet;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chrono::{DateTime, Utc};

use super::{Author, Event, MESSAGE_ID_BASE, Reaction, Sim};
use crate::Error;
use crate::core::respond::{Avatars, Channel, Prompt, Respond, Visibility};
use crate::core::vote::VOTE_EMOJIS;
use crate::core::{People, Post};
use crate::db::gym::models::{MessageRef, VoteRecord};
use crate::tasks::gym::votes::{Tally, VoteIo};

pub(super) struct SimIo<'a> {
    user: &'a str,
    now: DateTime<Utc>,
    people: &'a People,
    photos: &'a super::Photos,
    reactions: &'a Mutex<HashSet<Reaction>>,
    out: Mutex<Out>,
}

pub(super) struct Out {
    pub events: Vec<Event>,
    channel_id: u64,
    pub posts: usize,
    pub prompts: usize,
    command: Option<String>,
    deferred: Option<Deferred>,
    replied: Option<MessageRef>,
}

struct Deferred {
    at: usize,
    visibility: Visibility,
    post_id: Option<usize>,
}

pub(super) fn message_id(post_id: usize) -> u64 {
    MESSAGE_ID_BASE + post_id as u64
}

fn post_id_of(message_id: u64) -> Option<usize> {
    message_id
        .checked_sub(MESSAGE_ID_BASE)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|id| *id > 0)
}

pub(super) fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        std::thread::yield_now();
    }
}

impl Out {
    fn post(&mut self, post: Post) -> usize {
        self.posts += 1;
        self.events.push(Event::Post {
            id: self.posts,
            author: Author::Bot,
            post,
        });
        self.posts
    }

    pub fn post_mut(&mut self, message: MessageRef) -> Option<&mut Post> {
        let wanted = post_id_of(message.message_id)?;
        self.events.iter_mut().find_map(|event| match event {
            Event::Post { id, post, .. } if *id == wanted => Some(post),
            _ => None,
        })
    }

    fn open(&mut self, user: &str, deferred: Option<Visibility>) {
        if let Some(line) = self.command.take() {
            self.events.push(Event::Command {
                user: user.to_string(),
                line,
                deferred,
            });
        }
    }

    fn respond(&mut self, user: &str, visibility: Visibility, content: Response) {
        let (at, visibility, reserved) = match self.deferred.take() {
            Some(d) => (d.at, d.visibility, d.post_id),
            None => {
                self.open(user, None);
                (self.events.len(), visibility, None)
            }
        };
        let user = user.to_string();
        let event = match (content, visibility) {
            (Response::Prompt(prompt), _) => {
                self.prompts += 1;
                Event::Prompt {
                    id: self.prompts,
                    user,
                    text: prompt.content.clone(),
                    buttons: prompt.buttons.clone(),
                }
            }
            (Response::Text(text), Visibility::Ephemeral) => Event::Ephemeral { user, text },
            (Response::Text(text), Visibility::Public) => {
                let id = reserved.unwrap_or_else(|| {
                    self.posts += 1;
                    self.posts
                });
                self.replied = Some(MessageRef {
                    channel_id: self.channel_id,
                    message_id: message_id(id),
                });
                Event::Post {
                    id,
                    author: Author::Bot,
                    post: Post::text(text),
                }
            }
        };
        self.events.insert(at, event);
    }
}

enum Response<'p> {
    Text(String),
    Prompt(&'p Prompt),
}

impl<'a> SimIo<'a> {
    pub fn new(sim: &'a Sim, user: &'a str, command: Option<&str>) -> Self {
        Self {
            user,
            now: sim.seeded.now,
            people: &sim.seeded.people,
            photos: &sim.seeded.photos,
            reactions: &sim.reactions,
            out: Mutex::new(Out {
                events: Vec::new(),
                channel_id: sim.seeded.channel_id,
                posts: sim.post_count,
                prompts: sim.prompt_count,
                command: command.map(str::to_string),
                deferred: None,
                replied: None,
            }),
        }
    }

    fn out(&self) -> std::sync::MutexGuard<'_, Out> {
        self.out.lock().unwrap()
    }

    pub fn unanswered(&self) -> bool {
        self.out().command.is_some()
    }

    /// Records that the command got no answer at all.
    pub fn no_response(&self) {
        let mut out = self.out();
        out.open(self.user, None);
        let user = self.user.to_string();
        out.events.push(Event::NoResponse { user });
    }

    pub fn finish(self) -> Out {
        self.out.into_inner().unwrap()
    }
}

impl Respond for SimIo<'_> {
    async fn defer(&self, visibility: Visibility) -> Result<(), Error> {
        let mut out = self.out();
        out.open(self.user, Some(visibility));
        let post_id = (visibility == Visibility::Public).then(|| {
            out.posts += 1;
            out.posts
        });
        out.deferred = Some(Deferred {
            at: out.events.len(),
            visibility,
            post_id,
        });
        Ok(())
    }

    async fn reply(&self, content: String, visibility: Visibility) -> Result<(), Error> {
        self.out()
            .respond(self.user, visibility, Response::Text(content));
        Ok(())
    }

    async fn prompt(&self, prompt: &Prompt) -> Result<(), Error> {
        self.out()
            .respond(self.user, Visibility::Ephemeral, Response::Prompt(prompt));
        Ok(())
    }

    async fn replied(&self) -> Option<MessageRef> {
        self.out().replied
    }
}

impl Channel for SimIo<'_> {
    fn now(&self) -> DateTime<Utc> {
        self.now
    }

    async fn people(&self, _guild_id: u64, _user_ids: &[u64], _avatars: Avatars) -> People {
        self.people.clone()
    }

    async fn send(&self, channel_id: u64, mut post: Post) -> Result<MessageRef, Error> {
        post.react_with.clear();
        Ok(MessageRef {
            channel_id,
            message_id: message_id(self.out().post(post)),
        })
    }

    async fn react(&self, message: MessageRef, emoji: &str) -> Result<(), Error> {
        let mut out = self.out();
        let post = out.post_mut(message).ok_or("Unknown message")?;
        post.react_with.push(emoji.to_string());
        Ok(())
    }

    async fn hyped_photo(&self, hyped: &crate::core::wrapped::Hyped) -> Option<Vec<u8>> {
        self.photos.get(&hyped.log_id)
    }
}

impl VoteIo for SimIo<'_> {
    fn tally<'a>(
        &'a self,
        vote: &'a VoteRecord,
        voters: &'a [u64],
    ) -> Pin<Box<dyn Future<Output = Tally> + Send + 'a>> {
        let post_id = vote.message_id.and_then(post_id_of);
        Box::pin(async move {
            let Some(post_id) = post_id else {
                return Tally::default();
            };
            let reactions = self.reactions.lock().unwrap();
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
            self.out().post(Post::text(reply));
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
                    self.out().events.push(Event::Reaction {
                        user: self.people.name(user_id),
                        emoji: key.emoji,
                        post_id,
                        added: false,
                    });
                }
            }
            Ok(())
        })
    }
}
