#[derive(Debug, Clone, PartialEq)]
pub struct Post {
    pub content: String,
    pub files: Vec<File>,
    pub react_with: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub name: String,
    pub bytes: Vec<u8>,
}
