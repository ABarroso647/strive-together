use std::collections::BTreeMap;
use std::time::Duration;

use poise::serenity_prelude::{
    self as serenity, ChannelId, CreateAttachment, CreateMessage, GuildId, InteractionId,
    MessageId, ReactionType, UserId,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::*;

const GUILD: u64 = 1000;
const CHANNEL: u64 = 1001;
const OTHER: u64 = 1002;
const ADMIN: u64 = 10;
const MEMBER: u64 = 11;
const MIB: usize = 1024 * 1024;

async fn fake(bot_permissions: u64) -> (FakeDiscord, Http) {
    hosted(Guild {
        bot_permissions,
        ..guild()
    })
    .await
}

async fn hosted(guild: Guild) -> (FakeDiscord, Http) {
    let fake = FakeDiscord::start(guild).await;
    let http = fake.http();
    (fake, http)
}

fn guild() -> Guild {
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
    Guild {
        other_channels: vec![OTHER],
        ..Guild::new(GUILD, CHANNEL, members)
    }
}

/// The INTERACTION_CREATE payloads the fake sends from here on.
fn gateway(fake: &FakeDiscord) -> mpsc::UnboundedReceiver<(String, Value)> {
    let (events, queue) = mpsc::unbounded_channel();
    fake.state().gateway = Some(events);
    queue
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

/// Asserts the request failed and it is the only request the fake rejected.
fn rejected<T: std::fmt::Debug>(fake: &FakeDiscord, result: serenity::Result<T>, why: &str) {
    assert!(result.is_err(), "{why}: {result:?}");
    let violations = fake.violations();
    let requests: Vec<_> = violations
        .iter()
        .filter(|v| v.contains(" rejected: "))
        .collect();
    assert!(
        requests.len() == 1 && requests[0].contains(why),
        "{why}: {violations:?}"
    );
    fake.state().violations.clear();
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
async fn uploads_must_fit_the_file_and_request_limits() {
    let boosted = Uploads {
        per_file: 21 * MIB,
        per_request: 30 * MIB,
    };
    // (limits, file sizes, accepted)
    let cases = [
        (DEFAULT_UPLOADS, vec![20 * MIB], true),
        (DEFAULT_UPLOADS, vec![20 * MIB + 1], false),
        (DEFAULT_UPLOADS, vec![13 * MIB, 13 * MIB], false),
        (boosted, vec![20 * MIB + 1], true),
    ];
    for (uploads, sizes, accepted) in cases {
        let (fake, http) = hosted(Guild { uploads, ..guild() }).await;
        let mut queue = gateway(&fake);
        fake.gym(MEMBER, json!([]));
        let (_, event) = queue.try_recv().unwrap();
        assert_eq!(event["attachment_size_limit"], uploads.per_file);
        let message = sizes.iter().fold(CreateMessage::new(), |m, size| {
            m.add_file(CreateAttachment::bytes(vec![7u8; *size], "image.png"))
        });
        let sent = channel().send_message(&http, message).await;
        if accepted {
            let sent = sent.unwrap();
            let stored = fake.state().message(sent.id.get()).unwrap().attachments[0]
                .bytes
                .len();
            assert_eq!(stored, sizes[0]);
        } else {
            rejected(&fake, sent, "413");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn messages_must_have_something_to_show() {
    let (fake, http) = fake(permissions::BOT).await;
    rejected(&fake, post(&http, "").await, "50006");
    let sent = post(&http, "hello").await.unwrap();
    let blank = json!({ "content": "" });
    let edit = http
        .edit_message(channel(), sent.id, &blank, Vec::new())
        .await;
    rejected(&fake, edit, "50006");
    assert_eq!(
        fake.state().message(sent.id.get()).unwrap().content,
        "hello"
    );
}

#[tokio::test(start_paused = true)]
async fn embeds_are_stored_within_their_limits() {
    let embed = |title: usize, description: usize, fields: usize, value: usize| {
        let fields: Vec<_> = (0..fields)
            .map(|_| json!({ "name": "n", "value": "v".repeat(value) }))
            .collect();
        json!({ "title": "t".repeat(title), "description": "d".repeat(description), "fields": fields })
    };
    // (embeds, accepted)
    let cases = [
        (vec![embed(256, 4096, 25, 1024)], false),
        (vec![embed(256, 4096, 1, 1024)], true),
        (vec![embed(257, 1, 0, 0)], false),
        (vec![embed(1, 4097, 0, 0)], false),
        (vec![embed(1, 1, 26, 1)], false),
        (vec![embed(1, 1, 1, 0)], false),
        (vec![embed(1, 1, 1, 1025)], false),
        (vec![embed(0, 3000, 0, 0), embed(0, 3000, 0, 0)], true),
        (vec![embed(0, 3000, 0, 0), embed(0, 3001, 0, 0)], false),
    ];
    for (embeds, accepted) in cases {
        let (fake, http) = fake(permissions::BOT).await;
        let body = json!({ "embeds": embeds });
        let sent = http.send_message(channel(), Vec::new(), &body).await;
        if accepted {
            let id = sent.unwrap().id.get();
            assert_eq!(fake.state().message(id).unwrap().embeds, embeds);
        } else {
            rejected(&fake, sent, "embed over its limits");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn components_and_modals_stay_within_their_limits() {
    let button = |label: usize, id: usize| {
        json!([{ "type": 1, "components": [
            { "type": 2, "style": 1, "label": "l".repeat(label), "custom_id": "c".repeat(id) }
        ] }])
    };
    let modal = |title: usize| {
        json!({ "type": 9, "data": { "title": "t".repeat(title), "custom_id": "m", "components": [
            { "type": 1, "components": [
                { "type": 4, "style": 1, "label": "Weeks", "custom_id": "weeks" }
            ] }
        ] } })
    };
    for (components, accepted) in [
        (button(80, 100), true),
        (button(81, 1), false),
        (button(1, 101), false),
        (button(1, 0), false),
    ] {
        let (fake, http) = fake(permissions::BOT).await;
        let body = json!({ "content": "pick", "components": components });
        let sent = http.send_message(channel(), Vec::new(), &body).await;
        if accepted {
            sent.unwrap();
        } else {
            rejected(&fake, sent, "component over its limits");
        }
    }
    for (title, accepted) in [(45, true), (46, false)] {
        let (fake, http) = fake(permissions::BOT).await;
        let result = respond(&http, &fake.gym(MEMBER, json!([])), modal(title)).await;
        if accepted {
            result.unwrap();
        } else {
            rejected(&fake, result, "component over its limits");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn message_routes_enforce_their_channel() {
    let (fake, http) = fake(permissions::BOT).await;
    let sent = post(&http, "vote").await.unwrap().id;
    let other = ChannelId::new(OTHER);
    let wrong = http.get_message(other, sent).await;
    rejected(&fake, wrong, "404 Unknown Message");
    let react = http.create_reaction(other, sent, &fire()).await;
    rejected(&fake, react, "404 Unknown Message");
    let unknown = http.get_message(ChannelId::new(OTHER + 1), sent).await;
    rejected(&fake, unknown, "404 Unknown Channel");
    let elsewhere = other
        .send_message(&http, CreateMessage::new().content("hi"))
        .await
        .unwrap();
    assert_eq!(
        fake.state().message(elsewhere.id.get()).unwrap().channel_id,
        OTHER
    );
    let token = fake.gym_in(MEMBER, OTHER, json!([]));
    respond(
        &http,
        &token,
        json!({ "type": 4, "data": { "content": "hi" } }),
    )
    .await
    .unwrap();
    assert_eq!(fake.state().responses(&token)[0].channel_id, OTHER);
}

#[tokio::test(start_paused = true)]
async fn the_first_reaction_with_an_emoji_needs_add_reactions() {
    let (fake, http) = fake(permissions::BOT & !permissions::ADD_REACTIONS).await;
    let vote = post(&http, "vote").await.unwrap().id;
    let first = http.create_reaction(channel(), vote, &fire()).await;
    rejected(&fake, first, "403 Missing Permissions");
    fake.react(MEMBER, vote.get(), "🔥");
    http.create_reaction(channel(), vote, &fire())
        .await
        .unwrap();
    assert_eq!(
        fake.state().message(vote.get()).unwrap().reactors("🔥"),
        [MEMBER, BOT_ID]
    );
}

#[tokio::test(start_paused = true)]
async fn interactions_carry_resolved_options_and_guild_context() {
    let (fake, _http) = fake(permissions::BOT).await;
    let mut queue = gateway(&fake);
    let admin_role = GUILD + 1;
    fake.gym(
        MEMBER,
        json!([
            { "name": "user2", "type": 6, "value": ADMIN.to_string() },
            { "name": "role", "type": 8, "value": admin_role.to_string() },
        ]),
    );
    let (_, event) = queue.try_recv().unwrap();
    let resolved = &event["data"]["resolved"];
    assert_eq!(
        resolved["users"][ADMIN.to_string()]["id"],
        ADMIN.to_string()
    );
    assert!(resolved["members"][ADMIN.to_string()]["roles"].is_array());
    assert_eq!(resolved["roles"][admin_role.to_string()]["name"], "admin");
    assert_eq!(event["data"]["guild_id"], GUILD.to_string());
    assert_eq!(
        event["authorizing_integration_owners"]["0"],
        GUILD.to_string()
    );
    let guild = fake.state().guild_create();
    assert_eq!(guild["members"].as_array().unwrap().len(), 1);
    assert_eq!(guild["members"][0]["user"]["id"], BOT_ID.to_string());
}

#[tokio::test(start_paused = true)]
async fn autocomplete_answers_with_at_most_25_choices_in_time() {
    let (fake, http) = fake(permissions::BOT).await;
    let choices = |n: usize| {
        let choices: Vec<_> = (0..n)
            .map(|i| json!({ "name": i.to_string(), "value": i.to_string() }))
            .collect();
        json!({ "type": 8, "data": { "choices": choices } })
    };
    let typed = json!([{ "name": "group", "type": 3, "value": "li", "focused": true }]);
    let answered = fake.autocomplete(MEMBER, typed.clone());
    respond(&http, &answered, choices(MAX_CHOICES))
        .await
        .unwrap();
    assert_eq!(fake.state().choices(&answered).unwrap().len(), MAX_CHOICES);
    let too_many = fake.autocomplete(MEMBER, typed.clone());
    rejected(
        &fake,
        respond(&http, &too_many, choices(MAX_CHOICES + 1)).await,
        "25 choices",
    );
    let wrong_type = fake.autocomplete(MEMBER, typed.clone());
    let message = json!({ "type": 4, "data": { "content": "hi" } });
    rejected(
        &fake,
        respond(&http, &wrong_type, message).await,
        "response type is invalid",
    );
    let late = fake.autocomplete(MEMBER, typed);
    tokio::time::advance(ACK_DEADLINE + Duration::from_millis(1)).await;
    rejected(
        &fake,
        respond(&http, &late, choices(1)).await,
        "404 Unknown interaction",
    );
}

#[tokio::test(start_paused = true)]
async fn a_click_answered_with_type_6_edits_its_message_through_original() {
    let (fake, http) = fake(permissions::BOT).await;
    let command = fake.gym(MEMBER, json!([]));
    respond(&http, &command, ephemeral_prompt()).await.unwrap();
    let prompt = fake.state().responses(&command)[0].id;
    let click = fake.click(MEMBER, prompt, "go");
    respond(&http, &click, json!({ "type": 6 })).await.unwrap();
    let edit = json!({ "content": "chosen", "components": [] });
    http.edit_original_interaction_response(&click, &edit, Vec::new())
        .await
        .unwrap();
    assert_eq!(fake.state().message(prompt).unwrap().content, "chosen");
    assert!(fake.violations().is_empty());
}

#[tokio::test(start_paused = true)]
async fn links_count_history_and_ignore_punctuation_and_brackets() {
    let seen = 5_000;
    let (fake, http) = hosted(Guild {
        history: vec![(CHANNEL, seen)],
        ..guild()
    })
    .await;
    let link = |guild: &str, message: u64| {
        format!("https://discord.com/channels/{guild}/{CHANNEL}/{message}")
    };
    let gym = GUILD.to_string();
    let sent = post(&http, "target").await.unwrap().id.get();
    // (content, link found)
    let cases = [
        (format!("old {}.", link(&gym, seen)), Link::Live(seen)),
        (format!("see ({})!", link(&gym, sent)), Link::Live(sent)),
        (format!("[vote]({})", link(&gym, sent)), Link::Live(sent)),
        (
            format!("<{}>", link("@me", sent)),
            Link::Dead(link("@me", sent)),
        ),
    ];
    for (content, found) in cases {
        post(&http, &content).await.unwrap();
        assert_eq!(fake.state().links.last(), Some(&found), "{content}");
    }
    assert_eq!(fake.violations().len(), 1);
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
async fn interactions_must_be_answered_and_deferrals_filled() {
    let (fake, http) = fake(permissions::BOT).await;
    let never = |token: &str| {
        format!(
            "interaction {} was never acknowledged",
            interaction_id(token)
        )
    };
    let unfilled = |token: &str| {
        format!(
            "interaction {} was deferred but never answered",
            interaction_id(token)
        )
    };
    let ignored = fake.gym(MEMBER, json!([]));
    assert_eq!(fake.violations(), [never(&ignored)]);
    respond(&http, &ignored, json!({ "type": 5 }))
        .await
        .unwrap();
    assert_eq!(fake.violations(), [unfilled(&ignored)]);
    let edited = fake.gym(MEMBER, json!([]));
    respond(&http, &edited, json!({ "type": 5 })).await.unwrap();
    http.edit_original_interaction_response(&edited, &json!({ "content": "done" }), Vec::new())
        .await
        .unwrap();
    http.create_followup_message(&ignored, &json!({ "content": "done" }), Vec::new())
        .await
        .unwrap();
    assert!(fake.violations().is_empty());
}

#[tokio::test(start_paused = true)]
async fn network_work_before_the_answer_counts_against_the_3_seconds() {
    let slow = Latency {
        per_call: Duration::from_millis(500),
        per_mib: Duration::from_secs(1),
    };
    // (latency, REST calls before answering, MiB uploaded before answering, accepted)
    let cases = [
        (DEFAULT_LATENCY, 29, 0, true),
        (DEFAULT_LATENCY, 31, 0, false),
        (DEFAULT_LATENCY, 9, 19, true),
        (DEFAULT_LATENCY, 11, 19, false),
        (slow, 5, 0, true),
        (slow, 7, 0, false),
        (slow, 0, 3, false),
    ];
    for (latency, calls, mib, accepted) in cases {
        let (fake, http) = hosted(Guild { latency, ..guild() }).await;
        let token = fake.gym(MEMBER, json!([]));
        if mib > 0 {
            let file = CreateAttachment::bytes(vec![7u8; mib * MIB - 4096], "photo.png");
            channel()
                .send_message(&http, CreateMessage::new().add_file(file))
                .await
                .unwrap();
        }
        for _ in 0..calls {
            http.get_channel(channel()).await.unwrap();
        }
        let answer = respond(
            &http,
            &token,
            json!({ "type": 4, "data": { "content": "hi" } }),
        );
        let case = format!("{calls} calls, {mib} MiB");
        if accepted {
            answer.await.unwrap();
            assert!(fake.violations().is_empty(), "{case}");
        } else {
            rejected(&fake, answer.await, "404 Unknown interaction");
        }
    }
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
    let mut queue = gateway(&fake);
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
    parse("GuildChannel", state.channel(OTHER));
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

#[tokio::test(start_paused = true)]
async fn application_commands_must_fit_discord_limits() {
    let option = |name: &str| json!({ "type": 3, "name": name, "description": "Pick one" });
    let command = |name: &str, description: &str, options: Value| json!({ "type": 1, "name": name, "description": description, "options": options });
    let too_many_options: Vec<Value> = (0..26).map(|i| option(&format!("o{i}"))).collect();
    let choices = |count: usize, name_len: usize| -> Value {
        let choices: Vec<Value> = (0..count)
            .map(|i| json!({ "name": "x".repeat(name_len), "value": format!("v{i}") }))
            .collect();
        json!([{ "type": 3, "name": "pick", "description": "Pick one", "choices": choices }])
    };
    let long_name = "a".repeat(33);
    let long_description = "d".repeat(101);
    // (payload, accepted)
    let cases = [
        (
            vec![command("gym", "Gym tracker", json!([option("log")]))],
            true,
        ),
        (vec![command("gym", &long_description, json!([]))], false),
        (vec![command("gym", "", json!([]))], false),
        (vec![command("GYM", "Gym tracker", json!([]))], false),
        (vec![command(&long_name, "Gym tracker", json!([]))], false),
        (
            vec![command(
                "gym",
                "Gym tracker",
                Value::Array(too_many_options),
            )],
            false,
        ),
        (vec![command("gym", "Gym tracker", choices(26, 1))], false),
        (vec![command("gym", "Gym tracker", choices(1, 101))], false),
        (vec![command("gym", "Gym tracker", choices(25, 1))], true),
    ];
    for (payload, accepted) in cases {
        let (fake, http) = fake(permissions::BOT).await;
        let result = http
            .create_guild_commands(GuildId::new(GUILD), &payload)
            .await;
        if accepted {
            result.unwrap();
            assert_eq!(
                fake.state().guild_commands.get(&GUILD).map(Vec::len),
                Some(payload.len())
            );
            assert!(fake.violations().is_empty());
        } else {
            rejected(&fake, result, "400 Invalid Form Body");
            assert!(!fake.state().guild_commands.contains_key(&GUILD));
        }
    }
    let (fake, http) = fake(permissions::BOT).await;
    let payload = vec![command("gym", "Gym tracker", json!([]))];
    http.create_global_commands(&payload).await.unwrap();
    assert_eq!(fake.state().global_commands.len(), 1);
    let no_type = vec![json!({ "name": "gym", "description": "Gym tracker" })];
    let registered = http
        .create_guild_commands(GuildId::new(GUILD), &no_type)
        .await
        .unwrap();
    assert_eq!(
        (registered[0].name.as_str(), registered[0].kind),
        ("gym", serenity::CommandType::ChatInput)
    );
}
