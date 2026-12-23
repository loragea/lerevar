mod content_files;
mod esm_header;
mod fallback_keys;
mod global_cfg;
mod importer;
mod plugin_index;
mod settings_merge;

pub use content_files::{
    is_archive_file, is_openmw_content_file, is_package_plugin_path, is_record_plugin,
    RECORD_PLUGIN_EXTENSIONS,
};
pub(crate) use global_cfg::copy_file;
#[cfg(test)]
pub(crate) use global_cfg::tests::begun_session;
pub use global_cfg::{
    begin_openmw_launch, lerevar_openmw_scaffold_path, read_first_global_data_path,
    read_lerevar_base_data_path, resolve_global_openmw_cfg_path, resolve_openmw_global_paths,
    restore_interrupted_openmw_launch, restore_openmw_launch, setup_lerevar_openmw_scaffold,
    validate_lerevar_openmw_scaffold, OpenMwLaunchSession, OpenMwPaths, OPENMW_BACKUP_CFG,
    OPENMW_LEREVAR_CFG,
};
pub use importer::{
    apply_morrowind_ini_import, build_default_morrowind_ini, find_plugin_in_data_paths,
    import_morrowind_ini, load_cfg_file, parse_cfg_contents, quote_data_path,
    resolve_morrowind_ini, sort_content_plugins, unquote_data_path, write_to_file, ImportOptions,
    IniEncoding, MultiStrMap,
};
pub use plugin_index::{should_skip_plugin_search_dir, PluginIndex};
