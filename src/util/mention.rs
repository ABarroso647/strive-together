//! Shared Discord user mention formatting.

pub fn mention(id: u64) -> String {
    format!("<@{id}>")
}

/// Comma-separated mentions, e.g. `<@1>, <@2>`.
pub fn join_comma(ids: &[u64]) -> String {
    ids.iter()
        .map(|id| mention(*id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Space-separated mentions, e.g. `<@1> <@2>`.
pub fn join_space(ids: &[u64]) -> String {
    ids.iter()
        .map(|id| mention(*id))
        .collect::<Vec<_>>()
        .join(" ")
}
