# Strive Together Bot

A Discord bot for tracking fitness goals with weekly accountability. Currently supports gym workout tracking, with an extensible architecture for future trackers.

## Documentation

- **[Getting Started](GETTING_STARTED.md)** - Set up and run the bot locally
- **[Commands](COMMANDS.md)** - Full command reference
- **[Contributing](CONTRIBUTING.md)** - Understand the codebase and add features

## Features

### Gym Tracker
- **Workout Logging**: Log workouts with activity types, optional image proof, multi-user logging
- **Flexible Goals**: Total weekly goal + optional additive type/group requirements (all must be met)
- **Activity Groups**: Group types (e.g. push/pull/legs → "gym group") and set group-level goals
- **Weekly Summaries**: Auto-generated summary image posted at week rollover
- **Season Stats**: Season-scoped totals image with per-user breakdown
- **History**: Heatmap overview for all users; per-user table with week-by-week breakdown and goal changes
- **Seasons**: Named seasons (Szn 1, Szn 2, …); history is scoped per season
- **Season Wrapped**: When a season closes, the bot posts a recap: a lead-in message tagging every participant, headline stats, most hyped workout, most consistent, everyone's season, last place, a week-by-week dot-bar race GIF, an animated champion podium GIF and final standings
- **Reaction Tracking**: 🔥 reactions on log posts are recorded for the season wrapped
- **Image Storage**: Workout image URLs stored for the season wrapped
- **Disputes**: Vote to remove a logged workout that shouldn't count
- **Leave of Absence**: Community-voted LOA requests pause goal tracking while still counting logs

## Commands

All gym tracker commands are under the `/gym` parent:

### Admin
| Command | Description |
|---|---|
| `/gym setup` | Initialize tracker in this channel |
| `/gym start` | Start tracking — creates first period and Szn 1 |
| `/gym stop` | Pause tracking |
| `/gym info` | Show config, users, current period |
| `/gym config goal <n>` | Set default weekly goal for new users |
| `/gym config rollover <hour>` | Set the UTC hour on Sunday when the week rolls over (0–23) |
| `/gym set_period_end <time\|now>` | Shift when the current week ends |
| `/gym user add @user` | Add a user |
| `/gym user remove @user` | Remove a user |
| `/gym user list` | List tracked users |
| `/gym user import @user <json>` | Bulk-import historical data |
| `/gym user set_type_total @user <type> <n>` | Manually set a type total |
| `/gym user set_goal_stats @user <met> <missed>` | Manually set goal stats |
| `/gym add_type <group> <name>` | Add an activity type (assigned to a group) |
| `/gym remove_type <name>` | Remove an activity type |
| `/gym list_types` | List activity types grouped by group |
| `/gym group create <name>` | Create an activity group |
| `/gym group delete <name>` | Delete a group |
| `/gym group list` | Show groups and their assigned types |
| `/gym group assign <group> <type>` | Assign a type to a group |
| `/gym group unassign <type>` | Remove a type from its group |
| `/gym season new <include_current_week>` | End current season, post its wrapped, and start the next |
| `/gym season end <include_current_week>` | End the current season and post its wrapped, without starting a new one |
| `/gym season list` | List all seasons |
| `/gym force_rollover` | Manually trigger a weekly rollover (dev/admin) |
| `/gym re-evaluate` | Re-check and fix goal results for this season's completed weeks |

### User
| Command | Description |
|---|---|
| `/gym log <group> <type> [user2] [user3] [image]` | Log a workout |
| `/gym log_past <group> <type> <weeks_ago>` | Retroactively log for a past week |
| `/gym status` | Your current week progress embed |
| `/gym summary` | Weekly summary image for all users |
| `/gym totals` | Season stats image |
| `/gym history [@user] [season]` | Heatmap overview or per-user table |
| `/gym goal total <n>` | Set your total weekly goal |
| `/gym goal by_type <type> <n>` | Add a type requirement (additive) |
| `/gym goal by_group <group> <n>` | Add a group requirement (additive) |
| `/gym goal view` | View all your active goal constraints |
| `/gym goal reset` | Reset to server default, clear extra requirements |
| `/gym dispute <workout>` | Start a vote to remove a workout that shouldn't count |
| `/gym loa request` | Request a leave of absence (community vote) |

## Goal System

Goals are always **additive AND constraints**:
- `total_goal` is the floor — you must always hit it
- Type goals and group goals are extra requirements on top
- Example: `total=5 + push≥3 + cardio≥1` means you need 5+ workouts, at least 3 of which are push, at least 1 cardio

## Architecture

```
src/
├── main.rs                    # Entry point, event handler (🔥 reactions)
├── commands/gym/
│   ├── setup.rs               # setup, start, stop, info, config, period_info, set_period_end
│   ├── users.rs               # add/remove/list/import user, set_type_total, set_goal_stats
│   ├── types.rs               # add_type, remove_type, list_types
│   ├── groups.rs              # group create/delete/list/assign/unassign
│   ├── goals.rs               # goal total/by_type/by_group/view/reset
│   ├── log.rs                 # log, log_past
│   ├── stats.rs               # status, summary, totals, history
│   ├── season.rs              # season new/end/list
│   ├── loa.rs                 # loa request (leave of absence)
│   └── debug.rs               # force_rollover, re-evaluate
├── core/                      # Discord-free command logic returning Posts; season close + wrapped recap
├── db/gym/
│   ├── schema.rs              # All gym_ tables + indexes
│   ├── models.rs              # GuildConfig, Period, UserGoalConfig, Season
│   └── queries.rs             # All DB query functions
├── images/gym/
│   ├── summary.rs             # Weekly per-user card layout (progress bar + type grid)
│   ├── season.rs              # Season stats table image
│   └── history.rs             # Heatmap overview + per-user history table
├── sim/                       # Plays scenarios on a seeded demo season without Discord
├── tasks/gym/
│   ├── weekly_check.rs        # Smart-sleep rollover task, posts summary + season images
│   └── votes.rs               # Community votes: LOA requests, disputed workouts
└── util/
    └── time.rs                # format_datetime, parse_datetime, get_weekly_period_bounds_with_hour
```

## Simulator

Play the bot's scenarios in a terminal channel without Discord:

```bash
cargo run --features sim-tui --bin sim -- --list
cargo run --features sim-tui --bin sim -- week-in-the-life
```

The terminal player (`--features sim-tui` / the `sim` bin) is Unix-only: it talks to `/dev/tty` through `rustix` and does not build on Windows.

Take PNG shots without a terminal (the scenario plays to the end first):

```bash
cargo run --features sim-tui --bin sim -- week-in-the-life --shot week.png
cargo run --features sim-tui --bin sim -- week-in-the-life --shot week.png --cols 140 --rows 45
cargo run --features sim-tui --bin sim -- season-end --shots sim-shots
cargo run --features sim-tui --bin sim -- season-end --gif scroll.gif --cols 140 --rows 45
cargo run --features sim-tui --bin sim -- loa-prompt --as sinewy-bitterling --shot prompt.png
```

`--shot` writes the final view; `--shots DIR` writes one PNG per screen scrolling from the top to the bottom (`<scenario>-01.png`, ...); `--gif` writes an animated scroll-through. Shots show the channel as the scenario's first user unless `--as NAME` picks another of its users; ephemeral replies and prompts appear only for their requester, so `loa-prompt` (two open leave prompts) needs `--as` with a requester to show its buttons. In the interactive player, `Ctrl-S` saves the current view to `./sim-shots/<scenario>-<n>.png` and shows a brief `Saved ...` toast without touching the input.

`--mobile` caps message content at a phone-width column; `--tz ZONE` (an IANA name like `America/New_York` or a fixed offset like `-05:00`) sets the viewer's timezone for the header clock, `<t:...>` timestamps, "Today/Yesterday", date dividers and day splits; `--debug-ids` shows post ids (hidden from the default view). Ephemeral prompts render with a row of button chips (Primary blurple, Secondary grey, Success green, centered white labels) visible only to the prompt's user; a prompt that times out keeps its message but loses the buttons, and a clicked prompt is removed. Reaction pills are thin boxes on the cell grid: `▁` on the row above, `▏`/`▕` on the sides and `▔` on the row below, with a blurple border on reactions the viewer added. The command chip uses `∷` for Discord's app-command icon. Message text follows Discord markdown: `**bold**`, `*italic*`/`_italic_` (word-bounded, so `log_past` stays plain), `__underline__`, `~~strike~~`, `` `code` ``, `> ` and `>>> ` quotes with a thin bar on every wrapped row, muted `-# ` subtext, and bold `#`/`##`/`###` headers (headers stay one cell tall).

The image taker renders exactly what `App::draw` puts in a `TestBackend`, takes image and button-chip placement and clipping from `app::place_image` (buttons come from the layout's reported button rects, never from cell colours), and shares the terminal's `media` decode/fit/round helpers plus the bundled DejaVu Sans Mono text font (rendered with resvg; italics use the bundled DejaVu Sans Mono Oblique and Bold Oblique faces, strikethrough is a line through the run). Animated attachments show their settled last frame in headless shots and the frame on screen in `Ctrl-S` saves. Block elements (`▁▔▏▕▀▄█…`) are drawn as exact parts of the cell, the way terminals draw them, and a wide symbol's background spans both of its cells. Emoji are drawn from the `twemoji-assets` crate with resvg by the image taker only (the interactive terminal draws emoji with its own font): every two-cell emoji is the whole Twemoji at one size, centered in its two-cell box on the text row. The test suite checks that every image-taker cell is covered by DejaVu Sans Mono or `twemoji-assets`.

Known limits: the interactive player uses the terminal's fixed monospace font and cell size rather than Discord's proportional gg sans 16px, so line widths and small-text sizes differ; image-taker text uses DejaVu Sans Mono, and emoji are drawn by the terminal font (interactive) or `twemoji-assets` (image taker; Twemoji graphics © Twitter and contributors, CC-BY 4.0, crate MIT); reaction pills have square corners in both the terminal and the image taker, button chips are rounded only in the image taker, and image corners are approximated on the cell grid; message links, embeds and non-image attachment cards are not rendered; user and bot avatars are generated initials images rather than the real Discord pictures.

## Setup

### Prerequisites
- Docker and Docker Compose, OR Rust 1.80+
- Discord Bot Token with Server Members Intent + Message Content Intent enabled

### Discord Bot Permissions
Scopes: `bot`, `applications.commands`
Permissions: `Send Messages`, `Attach Files`, `Use Slash Commands`, `Add Reactions`, `Read Message History`

### Running

**Option 1 — Docker (recommended)**

Builds from source and runs with dev mode enabled:
```bash
cp .env.example .env
# Fill in DISCORD_TOKEN

docker compose up -d
```

**Option 2 — Pre-built image**

No build step — pulls the latest published image:
```bash
cp .env.example .env
# Fill in DISCORD_TOKEN

docker compose -f docker-compose.prod.yml pull
docker compose -f docker-compose.prod.yml up -d
```

**Option 3 — Run locally**
```bash
cp .env.example .env
cargo run
```

`ENVIRONMENT=development` (set in `.env` or the compose file) registers slash commands to your dev guild instantly. Without it, commands register globally and can take up to an hour to propagate.

## Data

SQLite at `./data/gym_tracker.db` (volume-mounted in Docker). All tables prefixed `gym_`.

Key tables: `gym_logs`, `gym_periods`, `gym_period_results`, `gym_period_type_counts`, `gym_seasons`, `gym_user_goal_config`, `gym_user_type_goals`, `gym_user_group_goals`, `gym_goal_history`, `gym_log_messages`, `gym_log_attachments`, `gym_log_reactions`

## Weekly Cycle

Periods run Sunday→Sunday. On startup and after each rollover, the bot calculates exactly when the next period ends and sleeps until then (plus a 30-second buffer). On rollover it:
1. Archives results to `gym_period_results` and `gym_period_type_counts`
2. Updates `gym_user_totals` and `gym_user_type_totals`
3. Posts weekly summary image to the configured channel
4. Posts season stats image (if a season is active)
5. Creates the next period

## License

MIT
