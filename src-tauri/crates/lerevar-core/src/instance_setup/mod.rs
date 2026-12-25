mod game_data;
mod instance_paths;
mod required_data_files;
mod search;
mod server_cfg;
mod server_password;

pub(crate) use game_data::OpenFolder;
pub use instance_paths::{
    ensure_instance_path_available, instance_folder_name, instance_paths, unique_instance_name,
    InstancePaths, INSTANCE_DATA_DIR_NAME,
};
pub use required_data_files::{build_required_data_files, write_required_data_files};
// Runtime inspection (`runtime::inspect`) locates the same pieces these
// modules already know how to find; it reuses their finders rather than
// growing a second set that could drift from them.
pub(crate) use required_data_files::{
    file_crc32_hex, find_tes3mp_server_data_dir, openmw_runtime_version, parse_openmw_version,
    BUILTIN_OMWSCRIPTS,
};
pub(crate) use search::folders_to_search;
#[cfg(target_os = "linux")]
pub(crate) use server_cfg::is_listed_publicly;
pub use server_cfg::{
    apply_server_defaults, clear_beside_server_cfg, create_instance_data_dir, instance_tes3mp_dir,
    read_tes3mp_client_settings, read_tes3mp_server_settings, update_server_connection_settings,
    write_owned_client_connection, write_tes3mp_client_connection, Tes3mpClientSettings,
    Tes3mpServerSettings, INSTANCE_TES3MP_DIR,
};
pub(crate) use server_cfg::{
    find_client_defaults_cfg, find_server_defaults_cfg, left_beside_server_cfg, server_home,
    server_homes, written_server_home, ServerCfg,
};
pub use server_password::{password_to_host_with, require_server_password};
