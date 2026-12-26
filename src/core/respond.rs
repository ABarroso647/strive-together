use chrono::{DateTime, Utc};

use crate::Error;
use crate::core::{People, Post};
use crate::db::gym::models::MessageRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Public,
    /// Only the user who ran the command sees it ("Only you can see this").
    Ephemeral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Success,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub id: &'static str,
    pub label: String,
    pub style: ButtonStyle,
}

/// An ephemeral reply with one row of buttons; the clicked button's id continues the command.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub content: String,
    pub buttons: Vec<Button>,
}

/// The jump link to a message in a guild channel.
pub fn message_link(guild_id: u64, message: MessageRef) -> String {
    format!(
        "https://discord.com/channels/{guild_id}/{}/{}",
        message.channel_id, message.message_id
    )
}

/// What the bot can do in a channel, inside or outside a command.
pub trait Channel: Sync {
    fn now(&self) -> DateTime<Utc>;
    fn people(&self, guild_id: u64, user_ids: &[u64]) -> impl Future<Output = People> + Send;
    /// Posts the text and files of `post` without a command line; reactions are added with `react`.
    fn send(
        &self,
        channel_id: u64,
        post: Post,
    ) -> impl Future<Output = Result<MessageRef, Error>> + Send;
    fn react(
        &self,
        message: MessageRef,
        emoji: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// The responses to one command interaction, shown under the "used /command" line.
pub trait Respond: Sync {
    /// Acknowledges the command; the next response takes this spot and this visibility.
    fn defer(&self, visibility: Visibility) -> impl Future<Output = Result<(), Error>> + Send;
    fn reply(
        &self,
        content: String,
        visibility: Visibility,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    fn prompt(&self, prompt: &Prompt) -> impl Future<Output = Result<(), Error>> + Send;
    /// The message of the last public reply, when it can be fetched.
    fn replied(&self) -> impl Future<Output = Option<MessageRef>> + Send;
}
