use std::collections::BTreeMap;
use std::time::Duration;

use poise::serenity_prelude::{
    self as serenity, ChannelId, CreateAttachment, CreateMessage, InteractionId, MessageId,
    ReactionType, UserId,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::*;

const GUILD: u64 = 1000;
const CHANNEL: u64 = 1001;
const ADMIN: u64 = 10;
const MEMBER: u64 = 11;

async fn fake(bot_permissions: u64) -> (FakeDiscord, Http) {
    let members = BTreeMap::from([
        (
            ADMIN,
            Member {
                name: "admin".into(),
                admin: true,
            },
        ),
        (
            MEMBER,
            Member {
                name: "member".into(),
                admin: false,
            },
        ),
    ]);
    let guild = Guild {
        id: GUILD,
        channel_id: CHANNEL,
        members,
        bot_permissions,
    };
    let fake = FakeDiscord::start(guild).await;
    let http = fake.http();
    (fake, http)
}

fn interaction_id(token: &str) -> InteractionId {
    InteractionId::new(token.trim_start_matches("token-").parse().unwrap())
}

fn channel() -> ChannelId {
    ChannelId::new(CHANNEL)
}

fn fire() -> ReactionType {
    ReactionType::Unicode("🔥".into())
}

/// Asserts the request failed and the fake recorded exactly that rejection.
fn rejected<T: std::fmt::Debug>(fake: &FakeDiscord, result: serenity::Result<T>, why: &str) {
    assert!(result.is_err(), "{why}: {result:?}");
    let violations = fake.violations();
    assert!(
        violations.len() == 1 && violations[0].contains(why),
        "{why}: {violations:?}"
    );
}

async fn post(http: &Http, content: &str) -> serenity::Result<serenity::Message> {
    channel()
        .send_message(http, CreateMessage::new().content(content))
        .await
}

async fn respond(http: &Http, token: &str, response: Value) -> serenity::Result<()> {
    http.create_interaction_response(interaction_id(token), token, &response, Vec::new())
        .await
}

fn ephemeral_prompt() -> Value {
    json!({
        "type": 4,
        "data": {
            "content": "prompt",
            "flags": 64,
            "components": [{ "type": 1, "components": [
                { "type": 2, "style": 1, "label": "Go", "custom_id": "go" }
            ] }],
        },
    })
}

#[tokio::test(start_paused = true)]
async fn content_over_2000_chars_is_rejected() {
    let (fake, http) = fake(permissions::BOT).await;
    let http = &http;
    let send = |content: String| {
        let body = json!({ "content": content });
        async move { http.send_message(channel(), Vec::new(), &body).await }
    };
    let longest = "é".repeat(MAX_CONTENT_CHARS);
    assert!(send(longest.clone()).await.is_ok());
    let result = send(format!("{longest}x")).await;
    rejected(&fake, result, "400 Must be 2000 or fewer");
}

#[tokio::test(start_paused = true)]
async fn attachments_over_8_mb_are_rejected() {
    let (fake, http) = fake(permissions::BOT).await;
    let upload = |size| {
        let file = CreateAttachment::bytes(vec![7u8; size], "image.png");
        channel().send_message(&http, CreateMessage::new().content("photo").add_file(file))
    };
    let sent = upload(MAX_ATTACHMENT_BYTES).await.unwrap();
    assert_eq!(sent.attachments[0].size as usize, MAX_ATTACHMENT_BYTES);
    assert_eq!(
        fake.state().message(sent.id.get()).unwrap().attachments[0]
            .bytes
            .len(),
        MAX_ATTACHMENT_BYTES
    );
    rejected(&fake, upload(MAX_ATTACHMENT_BYTES + 1).await, "413");
}

#[tokio::test(start_paused = true)]
async fn the_bot_needs_its_channel_permissions() {
    let cases: [(u64, &str); 2] = [
        (permissions::BOT & !permissions::SEND_MESSAGES, "send"),
        (permissions::MEMBER, "remove a reaction"),
    ];
    for (bot_permissions, action) in cases {
        let (fake, http) = fake(bot_permissions).await;
        let result = match action {
            "send" => post(&http, "hello").await.map(drop),
            _ => {
                let message = post(&http, "vote").await.unwrap();
                fake.react(MEMBER, message.id.get(), "🔥");
                http.delete_reaction(channel(), message.id, UserId::new(MEMBER), &fire())
                    .await
            }
        };
        rejected(&fake, result, "403 Missing Permissions");
    }
}

#[tokio::test(start_paused = true)]
async fn message_create_responses_carry_no_guild_id() {
    let (_fake, http) = fake(permissions::BOT).await;
    assert_eq!(post(&http, "hello").await.unwrap().guild_id, None);
}

#[tokio::test(start_paused = true)]
async fn message_links_must_open_a_live_guild_message() {
    let (fake, http) = fake(permissions::BOT).await;
    let target = post(&http, "target").await.unwrap().id;
    for (guild, live) in [(GUILD.to_string(), true), ("@me".to_string(), false)] {
        let link = format!("https://discord.com/channels/{guild}/{CHANNEL}/{target}");
        post(&http, &format!("see {link}")).await.unwrap();
        let expected = if live {
            Link::Live(target.get())
        } else {
            Link::Dead(link)
        };
        assert_eq!(fake.state().links.last(), Some(&expected));
    }
    assert!(fake.violations()[0].starts_with("dead message link"));
}

#[tokio::test(start_paused = true)]
async fn ephemeral_messages_are_only_reachable_through_their_webhook() {
    let (fake, http) = fake(permissions::BOT).await;
    let token = fake.gym(MEMBER, json!([]));
    respond(&http, &token, ephemeral_prompt()).await.unwrap();
    let prompt = MessageId::new(fake.state().responses(&token)[0].id);
    let edit = json!({ "content": "done", "components": [] });
    http.edit_followup_message(&token, prompt, &edit, Vec::new())
        .await
        .unwrap();
    assert_eq!(fake.state().message(prompt.get()).unwrap().content, "done");
    let result = http
        .edit_message(channel(), prompt, &edit, Vec::new())
        .await;
    rejected(&fake, result, "404 Unknown Message");
}

#[tokio::test(start_paused = true)]
async fn interactions_must_be_acknowledged_within_3_seconds() {
    let (fake, http) = fake(permissions::BOT).await;
    let ignored = fake.gym(MEMBER, json!([]));
    let late = fake.gym(MEMBER, json!([]));
    tokio::time::advance(ACK_DEADLINE + Duration::from_millis(1)).await;
    let result = respond(
        &http,
        &late,
        json!({ "type": 4, "data": { "content": "hi" } }),
    )
    .await;
    assert!(result.is_err());
    let violations = fake.violations();
    assert!(
        violations[0].contains("404 Unknown interaction"),
        "{violations:?}"
    );
    let never = |token: &str| {
        format!(
            "interaction {} was never acknowledged",
            interaction_id(token)
        )
    };
    assert!(violations.contains(&never(&ignored)) && violations.contains(&never(&late)));
}

#[tokio::test(start_paused = true)]
async fn interaction_tokens_expire_after_15_minutes() {
    let (fake, http) = fake(permissions::BOT).await;
    let token = fake.gym(MEMBER, json!([]));
    respond(&http, &token, json!({ "type": 5 })).await.unwrap();
    tokio::time::advance(TOKEN_LIFE + Duration::from_secs(1)).await;
    let result = http
        .create_followup_message(&token, &json!({ "content": "late" }), Vec::new())
        .await;
    rejected(&fake, result, "401 Invalid Webhook Token");
}

#[tokio::test(start_paused = true)]
async fn response_types_must_fit_the_interaction() {
    let (fake, http) = fake(permissions::BOT).await;
    let command = fake.gym(MEMBER, json!([]));
    let result = respond(&http, &command, json!({ "type": 6 })).await;
    rejected(&fake, result, "400 Interaction response type is invalid");
}

#[tokio::test(start_paused = true)]
async fn component_clicks_are_acknowledged_once_and_delete_their_prompt() {
    let (fake, http) = fake(permissions::BOT).await;
    let command = fake.gym(MEMBER, json!([]));
    respond(&http, &command, ephemeral_prompt()).await.unwrap();
    let prompt = fake.state().responses(&command)[0].id;
    let click = fake.click(MEMBER, prompt, "go");
    respond(&http, &click, json!({ "type": 6 })).await.unwrap();
    http.delete_followup_message(&command, MessageId::new(prompt))
        .await
        .unwrap();
    assert!(fake.state().message(prompt).unwrap().deleted);
    let again = respond(&http, &click, json!({ "type": 6 })).await;
    rejected(
        &fake,
        again,
        "400 Interaction has already been acknowledged",
    );
}

#[tokio::test(start_paused = true)]
async fn reaction_lists_page_by_user_and_cap_the_limit() {
    let (fake, http) = fake(permissions::BOT).await;
    let vote = post(&http, "vote").await.unwrap().id;
    http.create_reaction(channel(), vote, &fire())
        .await
        .unwrap();
    for user in [MEMBER, ADMIN] {
        fake.react(user, vote.get(), "🔥");
    }
    let emoji = fire();
    let page = |limit, after| http.get_reaction_users(channel(), vote, &emoji, limit, after);
    let ids = |users: Vec<serenity::User>| users.iter().map(|u| u.id.get()).collect::<Vec<_>>();
    assert_eq!(ids(page(2, None).await.unwrap()), [ADMIN, MEMBER]);
    assert_eq!(ids(page(2, Some(MEMBER)).await.unwrap()), [BOT_ID]);
    http.delete_reaction(channel(), vote, UserId::new(MEMBER), &fire())
        .await
        .unwrap();
    assert_eq!(ids(page(100, None).await.unwrap()), [ADMIN, BOT_ID]);
    rejected(
        &fake,
        page(101, None).await,
        "400 limit must be between 1 and 100",
    );
}

#[tokio::test(start_paused = true)]
async fn fake_payloads_parse_as_serenity_models() {
    let (fake, http) = fake(permissions::BOT).await;
    let (events, mut queue) = mpsc::unbounded_channel();
    fake.state().gateway = Some(events);
    let message = post(&http, "vote").await.unwrap();
    respond(&http, &fake.gym(MEMBER, json!([])), ephemeral_prompt())
        .await
        .unwrap();
    let prompt = fake.state().messages.last().unwrap().id;
    fake.click(MEMBER, prompt, "go");
    fake.react(MEMBER, message.id.get(), "🔥");
    fake.unreact(MEMBER, message.id.get(), "🔥");
    let state = fake.state();
    let parse = |kind: &str, value: Value| {
        let parsed = match kind {
            "GUILD_CREATE" => serde_json::from_value::<serenity::Guild>(value).map(drop),
            "PartialGuild" => serde_json::from_value::<serenity::PartialGuild>(value).map(drop),
            "GuildChannel" => serde_json::from_value::<serenity::GuildChannel>(value).map(drop),
            "Member" => serde_json::from_value::<serenity::Member>(value).map(drop),
            "INTERACTION_CREATE" => {
                serde_json::from_value::<serenity::Interaction>(value).map(drop)
            }
            _ => serde_json::from_value::<serenity::Reaction>(value).map(drop),
        };
        assert!(parsed.is_ok(), "{kind}: {parsed:?}");
    };
    parse("GUILD_CREATE", state.guild_create());
    parse("PartialGuild", state.partial_guild());
    parse("GuildChannel", state.channel());
    parse("Member", state.member(ADMIN));
    drop(state);
    let mut kinds = Vec::new();
    while let Ok((kind, event)) = queue.try_recv() {
        parse(&kind, event);
        kinds.push(kind);
    }
    let expected = [
        "INTERACTION_CREATE",
        "INTERACTION_CREATE",
        "MESSAGE_REACTION_ADD",
        "MESSAGE_REACTION_REMOVE",
    ];
    assert_eq!(kinds, expected);
}
