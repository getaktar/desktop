//! Commands that touch the database or the credential store run off the
//! thread that draws the windows and answers the hotkeys. Making them async
//! would be enough for that, but not keep their order: two quick clicks on
//! a star could be saved the other way round. So these stay ordinary
//! commands, and each group of them has a lane that runs them one after
//! another, as the windows sent them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tauri::ipc::Invoke;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaneName {
    /// Edits to the Library.
    Library,
    /// The text index, whose work can take a while.
    TextIndex,
    /// Destinations and their keys: the credential store can be slow, or
    /// ask to be unlocked (Linux).
    Destinations,
}

fn lane_of(command: &str) -> Option<LaneName> {
    match command {
        "library_create_group" | "library_rename_group" | "library_set_tag_color" | "library_delete_group" | "library_add_members" | "library_add_tags"
        | "library_remove_members" | "library_set_starred" | "library_restore_stars" | "library_set_note" | "bucket_move_split" | "sync_devices" | "editor_load" => {
            Some(LaneName::Library)
        }
        "text_index_status" | "text_index_older_uploads" | "text_index_index_older" | "text_index_rebuild" | "text_index_clear" => Some(LaneName::TextIndex),
        "save_destination" | "duplicate_destination" | "import_destination" | "set_default_destination" | "set_kind_destination" | "has_cloudflare_token"
        | "has_virus_total_key" | "set_virus_total_key" => Some(LaneName::Destinations),
        _ => None,
    }
}

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Waiting {
    jobs: VecDeque<Job>,
    running: bool,
}

/// Runs what it's given in order, on a thread it only holds while there's
/// something to do.
#[derive(Clone, Default)]
struct Lane(Arc<Mutex<Waiting>>);

impl Lane {
    fn run(&self, job: impl FnOnce() + Send + 'static) {
        {
            let mut waiting = self.0.lock().unwrap();
            waiting.jobs.push_back(Box::new(job));
            if std::mem::replace(&mut waiting.running, true) {
                return;
            }
        }
        let lane = self.clone();
        tauri::async_runtime::spawn_blocking(move || lane.work());
    }

    fn work(&self) {
        loop {
            let job = {
                let mut waiting = self.0.lock().unwrap();
                match waiting.jobs.pop_front() {
                    Some(job) => job,
                    None => {
                        waiting.running = false;
                        return;
                    }
                }
            };
            // One that panics must not hold up the ones after it.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
                log::error!("A command failed unexpectedly");
            }
        }
    }
}

/// `handler` (`tauri::generate_handler`), with the commands above in their
/// lanes. Tauri calls it in the order the windows' calls arrive.
pub fn in_lanes(handler: impl Fn(Invoke) -> bool + Send + Sync + 'static) -> impl Fn(Invoke) -> bool + Send + Sync + 'static {
    let handler = Arc::new(handler);
    let (library, text_index, destinations) = (Lane::default(), Lane::default(), Lane::default());
    move |invoke| {
        let lane = match lane_of(invoke.message.command()) {
            None => return handler(invoke),
            Some(LaneName::Library) => &library,
            Some(LaneName::TextIndex) => &text_index,
            Some(LaneName::Destinations) => &destinations,
        };
        let handler = handler.clone();
        lane.run(move || {
            handler(invoke);
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_lane_keeps_the_order() {
        let lane = Lane::default();
        let (sender, receiver) = mpsc::channel();
        for number in 0..200u64 {
            let sender = sender.clone();
            lane.run(move || {
                // Without the lane the first ones would finish last.
                std::thread::sleep(Duration::from_micros(200 - number));
                sender.send(number).unwrap();
            });
        }
        let order: Vec<u64> = (0..200).map(|_| receiver.recv_timeout(Duration::from_secs(10)).unwrap()).collect();
        assert_eq!(order, (0..200).collect::<Vec<_>>());
    }

    #[test]
    fn a_failed_command_does_not_stop_its_lane() {
        let lane = Lane::default();
        let (sender, receiver) = mpsc::channel();
        lane.run(|| panic!("on purpose"));
        let first = sender.clone();
        lane.run(move || first.send(1).unwrap());
        assert_eq!(receiver.recv_timeout(Duration::from_secs(10)), Ok(1));
        // And it starts again after it ran out of work.
        std::thread::sleep(Duration::from_millis(50));
        lane.run(move || sender.send(2).unwrap());
        assert_eq!(receiver.recv_timeout(Duration::from_secs(10)), Ok(2));
    }

    /// An async one would lose its order all the same, and a renamed one
    /// would quietly go back to the main thread.
    #[test]
    fn every_command_in_a_lane_exists_and_is_not_async() {
        let sources = [include_str!("commands.rs"), include_str!("library/commands.rs"), include_str!("sync/commands.rs"), include_str!("captures/commands.rs")];
        let this = include_str!("command_lanes.rs");
        let table = &this[this.find("fn lane_of").unwrap()..this.find("type Job").unwrap()];
        let names: Vec<&str> = table.split('"').skip(1).step_by(2).collect();
        assert!(names.len() > 20);
        for name in names {
            assert!(lane_of(name).is_some());
            assert!(sources.iter().any(|source| source.contains(&format!("\npub fn {name}("))), "{name}");
        }
    }
}
