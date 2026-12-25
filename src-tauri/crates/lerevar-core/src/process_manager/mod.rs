mod fence;
mod orderly_end;
mod profile;
pub mod spawn;
pub mod state;
mod trial;
pub mod types;

pub(crate) use fence::TrialFolders;
pub use fence::{parse_game_server_fence, Fence, FenceSettings};
pub use spawn::{
    find_tes3mp_server_exe, launch_tes3mp_client, launch_tes3mp_server,
    launch_tes3mp_server_requiring, stop_tes3mp_process, ChosenScripts,
};
pub use state::{spawn_exit_watcher, ProcessManager};
pub(crate) use trial::{try_server, End, Ended, Limits};
pub use types::*;
