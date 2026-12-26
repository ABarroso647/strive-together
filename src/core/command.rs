use crate::Error;
use crate::core::dispute;
use crate::core::loa::{self, Asked};
use crate::core::log::{self, Logged, WeeksAgo};
use crate::core::respond::{Avatars, Channel, Respond, Visibility, message_link};
use crate::core::season;
use crate::core::vote::{self, VOTE_EMOJIS};
use crate::db::Database;
use crate::db::gym::models::{MessageRef, VoteTable};
use crate::db::gym::queries;
use crate::tasks::gym::votes::VoteIo;
use crate::tasks::gym::weekly_check::post_rollover;
use crate::util::time::format_datetime;

/// A photo attached to `/gym log`.
pub struct Image {
    pub url: String,
    pub filename: String,
}

/// A slash command with its arguments resolved; Discord and the sim both run it through `run`.
pub enum Command {
    Log {
        activity_type: String,
        others: Vec<u64>,
        image: Option<Image>,
    },
    LogPast {
        activity_type: String,
        weeks_ago: WeeksAgo,
        others: Vec<u64>,
    },
    Dispute {
        log_id: i64,
    },
    LoaRequest {
        weeks: String,
        start_date: Option<String>,
    },
    SeasonNew {
        include_current_week: bool,
    },
    SeasonEnd {
        include_current_week: bool,
    },
    SeasonList,
}

/// What a finished command leaves behind for its caller.
pub enum Ran {
    Done,
    /// The workout reply, with the log it recorded.
    Logged(MessageRef, Logged),
    /// The prompt is up; [`answer`] continues with the clicked button.
    Asked(Asked),
}

pub(crate) async fn run(
    reply: &impl Respond,
    channel: &impl Channel,
    votes: &impl VoteIo,
    db: &Database,
    guild_id: u64,
    command_channel_id: u64,
    user_id: u64,
    command: Command,
) -> Result<Ran, Error> {
    match command {
        Command::Log {
            activity_type,
            others,
            image,
        } => {
            let logged = {
                let conn = db.conn();
                let url = image.as_ref().map(|i| i.url.as_str());
                log::log(
                    &conn,
                    guild_id,
                    user_id,
                    &others,
                    &activity_type,
                    url,
                    channel.now(),
                )?
            };
            reply
                .reply(logged.post.content.clone(), Visibility::Public)
                .await?;
            let Some(message) = reply.replied().await else {
                return Ok(Ran::Done);
            };
            for emoji in &logged.post.react_with {
                let _ = channel.react(message, emoji).await;
            }
            let photo = image
                .as_ref()
                .map(|i| (i.url.as_str(), i.filename.as_str()));
            log::record_message(
                &db.conn(),
                guild_id,
                user_id,
                &logged,
                message.channel_id,
                message.message_id,
                photo,
                channel.now(),
            );
            Ok(Ran::Logged(message, logged))
        }
        Command::LogPast {
            activity_type,
            weeks_ago,
            others,
        } => {
            let response = {
                let conn = db.conn();
                let now = channel.now();
                log::log_past(
                    &conn,
                    guild_id,
                    user_id,
                    &others,
                    &activity_type,
                    weeks_ago,
                    now,
                )?
            };
            reply.reply(response, Visibility::Public).await?;
            Ok(Ran::Done)
        }
        Command::Dispute { log_id } => {
            reply.defer(Visibility::Ephemeral).await?;
            let opened = {
                let conn = db.conn();
                dispute::open(&conn, guild_id, user_id, log_id, channel.now())?
            };
            let sent = match channel.send(opened.channel_id, opened.post).await {
                Ok(sent) => sent,
                Err(e) => {
                    queries::delete_dispute(&db.conn(), opened.id)?;
                    return Err(e);
                }
            };
            {
                let conn = db.conn();
                vote::record_message(&conn, VoteTable::Dispute, opened.id, sent.message_id)?;
            }
            for emoji in VOTE_EMOJIS {
                channel.react(sent, emoji).await?;
            }
            tracing::info!(
                "guild={guild_id} user={user_id} cmd=dispute dispute_id={} log_id={log_id} type={} users={:?}",
                opened.id,
                opened.activity_type,
                opened.users
            );
            let link = message_link(guild_id, sent);
            reply
                .reply(dispute::vote_posted(&link), Visibility::Ephemeral)
                .await?;
            Ok(Ran::Done)
        }
        Command::LoaRequest { weeks, start_date } => {
            let weeks = loa::parse_weeks(&weeks)?;
            let request = {
                let conn = db.conn();
                loa::request(&conn, guild_id, user_id, weeks, start_date.as_deref())?
            };
            let prompt = request.prompt(weeks);
            reply.prompt(&prompt).await?;
            Ok(Ran::Asked(Asked {
                request,
                weeks,
                prompt,
            }))
        }
        Command::SeasonNew {
            include_current_week,
        } => {
            close_season(
                reply,
                channel,
                votes,
                db,
                guild_id,
                user_id,
                command_channel_id,
                season::After::NextSeason,
                include_current_week,
            )
            .await
        }
        Command::SeasonEnd {
            include_current_week,
        } => {
            close_season(
                reply,
                channel,
                votes,
                db,
                guild_id,
                user_id,
                command_channel_id,
                season::After::OffSeason,
                include_current_week,
            )
            .await
        }
        Command::SeasonList => {
            let response = season::list(&db.conn(), guild_id)?;
            reply.reply(response, Visibility::Public).await?;
            Ok(Ran::Done)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn close_season(
    reply: &impl Respond,
    channel: &impl Channel,
    votes: &impl VoteIo,
    db: &Database,
    guild_id: u64,
    user_id: u64,
    command_channel_id: u64,
    after: season::After,
    include_current_week: bool,
) -> Result<Ran, Error> {
    let closing = season::prepare(
        &db.conn(),
        guild_id,
        after,
        season::CurrentWeek::from(include_current_week),
    )?;
    reply.defer(Visibility::Public).await?;
    let now = channel.now();
    if closing.needs_rollover(now) {
        post_rollover(channel, votes, db, &closing.config, |people, now| {
            season::final_week(db, &closing, people, now)
        })
        .await?;
    }
    let (closed, members) = {
        let conn = db.conn();
        let closed = season::close(&conn, user_id, &closing, command_channel_id, now)?;
        let members = match closed.season_id() {
            Some(season_id) => {
                crate::core::wrapped::stats::participants(&conn, guild_id, season_id)?
            }
            None => Vec::new(),
        };
        (closed, members)
    };
    let people = channel.people(guild_id, &members, Avatars::Download).await;
    let recap = season::recap(&db.conn(), closed, &people)?;
    let photo = match recap.hyped() {
        Some(hyped) => channel.hyped_photo(hyped).await,
        None => None,
    };
    let (reply_text, wrapped) = recap.into_parts();
    reply.reply(reply_text, Visibility::Public).await?;
    if let Some(wrapped) = wrapped {
        let posts = crate::core::wrapped::wrapped_posts(&wrapped, &people, photo.as_deref())?;
        for post in posts {
            channel.send(closing.config.channel_id, post).await?;
        }
    }
    Ok(Ran::Done)
}

/// Continues an LOA request after the requester clicked `button` on its prompt.
pub async fn answer(
    channel: &impl Channel,
    db: &Database,
    asked: &Asked,
    button: &str,
) -> Result<(), Error> {
    let weeks = match button {
        loa::CANCEL => return Ok(()),
        loa::CONFIRM_EXTRA => asked.weeks + 1,
        _ => asked.weeks,
    };
    let request = &asked.request;
    let draft = request.vote(weeks, channel.now())?;
    let sent = channel.send(request.channel_id, draft.post.clone()).await?;
    let loa_id = {
        let conn = db.conn();
        loa::open(&conn, request, &draft, sent.message_id)?
    };
    for emoji in VOTE_EMOJIS {
        channel.react(sent, emoji).await?;
    }
    let (start, end) = (
        format_datetime(&draft.loa_start),
        format_datetime(&draft.loa_end),
    );
    tracing::info!(
        "guild={} user={} cmd=loa_request weeks={weeks} start={} end={} loa_id={loa_id}",
        request.guild_id,
        request.user_id,
        &start[..10],
        &end[..10],
    );
    Ok(())
}
