/// A message the bot posts to a channel, with optional attachments and reactions.
#[derive(Debug, Clone, PartialEq)]
pub struct Post {
    pub content: String,
    pub files: Vec<File>,
    pub react_with: Vec<String>,
}

impl Post {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            files: Vec::new(),
            react_with: Vec::new(),
        }
    }

    pub fn with_file(content: impl Into<String>, name: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            files: vec![File::attachment(name, bytes)],
            ..Self::text(content)
        }
    }

    pub fn react(mut self, emoji: impl Into<String>) -> Self {
        self.react_with.push(emoji.into());
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Attachment,
    LinkPreview,
}

/// An outbound file: an uploaded attachment or the image behind a `[label](url)` link preview.
#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub name: String,
    pub bytes: Vec<u8>,
    pub kind: FileKind,
}

impl File {
    pub fn attachment(name: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            bytes,
            kind: FileKind::Attachment,
        }
    }

    pub fn link_preview(name: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            bytes,
            kind: FileKind::LinkPreview,
        }
    }
}
