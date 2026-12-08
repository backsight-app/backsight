//! Special start modes: `backsight.exe --<mode>` does one job and exits, before any window opens.
//! Each mode lives in its own module.

/// The exit code when a mode ran, `None` for a normal start.
pub fn run() -> Option<i32> {
    match std::env::args().nth(1)?.as_str() {
        // The setup check's encoder test, in its own process so a stuck driver can't freeze Backsight.
        "--probe-encoders" => Some(crate::probe_child::run()),
        // Setup's speed test of the chosen encoder, in its own process for the same reason.
        "--tune-encoder" => Some(crate::probe_child::tune()),
        // A problem report on the desktop, also when Backsight itself is frozen.
        "--report" => Some(crate::report::run()),
        // Captions for a saved clip, in their own low-priority process (ADR 0016).
        backsight_captions::CHILD_FLAG => Some(backsight_captions::child_process()),
        // Finding highlights in a recording, in its own low-priority process (ADR 0018).
        backsight_engine::highlights::CHILD_FLAG => Some(backsight_engine::highlights::child_process()),
        backsight_engine::highlights::LEARN_FLAG => Some(backsight_engine::highlights::learn_process()),
        // Making one short, in its own low-priority process (ADR 0019).
        backsight_engine::shorts::CHILD_FLAG => {
            let _ = backsight_engine::logging::init_child("shorts");
            Some(backsight_engine::shorts::child_process())
        }
        // The first words said in each highlight, for its title, in its own low-priority process.
        backsight_engine::titles::CHILD_FLAG => Some(backsight_engine::titles::child_process()),
        // Reading a video Backsight didn't make, so a bad file can't crash the app.
        backsight_engine::media_child::CHILD_FLAG => Some(backsight_engine::media_child::child_process()),
        // Removes the AI helper's keys from Credential Manager; a real uninstall runs it (ADR 0020).
        backsight_engine::credentials::FORGET_FLAG => Some(backsight_engine::credentials::child_process()),
        _ => None,
    }
}
