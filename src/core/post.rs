/// A message the bot posts to a channel, with optional attachments and reactions.
#[derive(Debug, Clone, PartialEq)]
pub struct Post {
    /// Message text.
    pub content: String,
    /// Attachments to upload with the message.
    pub files: Vec<File>,
    /// Emoji the bot should react with after posting.
    pub react_with: Vec<String>,
}

impl Post {
    /// A text-only post with no reactions.
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            files: Vec::new(),
            react_with: Vec::new(),
        }
    }

    /// A post carrying one attachment.
    pub fn with_file(content: impl Into<String>, name: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            files: vec![File {
                name: name.into(),
                bytes,
            }],
            ..Self::text(content)
        }
    }

    /// Adds an emoji the bot should react with.
    pub fn react(mut self, emoji: impl Into<String>) -> Self {
        self.react_with.push(emoji.into());
        self
    }
}

/// An outbound attachment.
#[derive(Debug, Clone, PartialEq)]
pub struct File {
    /// Filename shown in Discord.
    pub name: String,
    /// File contents.
    pub bytes: Vec<u8>,
}
