use std::path::PathBuf;

use gym_tracker_bot::core::wrapped::{Wrapped, wrapped_posts};
use gym_tracker_bot::db::gym::queries;
use gym_tracker_bot::sim::seed::demo_season;

fn main() -> Result<(), gym_tracker_bot::Error> {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/wrapped".to_string()),
    );
    std::fs::create_dir_all(&out)?;

    let seeded = demo_season();
    let conn = seeded.db.conn();
    let season = queries::get_current_season(&conn, seeded.guild_id)?.ok_or("no current season")?;
    let wrapped = Wrapped::load(&conn, season.id, &seeded.people)?.ok_or("no weeks")?;
    let photo = wrapped
        .hyped
        .as_ref()
        .and_then(|h| seeded.photos.get(&h.log_id));
    let posts = wrapped_posts(&wrapped, &seeded.people, photo.as_deref())?;

    let mut messages = String::new();
    let mut file_index = 0usize;
    for post in &posts {
        messages.push_str(&post.content);
        messages.push('\n');
        for file in &post.files {
            file_index += 1;
            let name = format!("{}_{}", file_index, file.name);
            std::fs::write(out.join(&name), &file.bytes)?;
            messages.push_str(&format!("  [{}, {} KB]\n", name, file.bytes.len() / 1024));
        }
        messages.push('\n');
    }
    std::fs::write(out.join("messages.txt"), &messages)?;
    print!("{}", messages);
    println!("Wrote {} posts to {}", posts.len(), out.display());
    Ok(())
}
