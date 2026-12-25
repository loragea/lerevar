use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lerevar_core::data::InstanceConfig;
use lerevar_core::hosted_servers::{parse_game_ports, Fate, Taken};
use lerevar_core::instance_data::{
    load_load_order, load_manifest, load_order_path, manifest_path, resolve_load_order,
    resolve_package_data_dir,
};
use lerevar_core::instance_setup::{
    instance_tes3mp_dir, password_to_host_with, read_tes3mp_server_settings,
};
use lerevar_core::process_manager::{find_tes3mp_server_exe, Fence};
use lerevar_core::runtime::{
    inspect, load_download_page, normalize_runtime_hint, server_build, server_cannot_start,
    RuntimeHint, RuntimeSource,
};
use lerevar_core::server_scripts::sources::{lacking, ScriptSources};

use crate::config::ResolvedConfig;
use crate::manifest::missing_game_files_warning;
use crate::servers::{fence_settings, look_over, repeated, Others};
use crate::tls::TlsSettings;

/// Resolves everything a run would need (paths, exe, mod list, manifest) and
/// prints a summary, without starting any servers. Returns `true` when the
/// instance is actually hostable.
///
/// The TES3MP runtime is reported but doesn't by itself fail the check, since
/// `--sync-only` runs never start it. What does fail is a missing password, which
/// players sync with too, and so a missing `tes3mp-server-default.cfg`. A missing
/// load order *does* fail: a run
/// would refuse to guess a mod list, and a client hitting a manifest-less host
/// gets 404s rather than an empty-but-valid sync.
///
/// So does a `gamePorts` that is no range, and a `gameServerFence` that cannot be used.
/// A server beside the first never fails the check: a run hosts the rest without it, and
/// this must not keep it from that.
///
/// TLS *does* fail the check when it is configured and unloadable, for the
/// same reason: a run would exit 1 on it, and `--check` exists to find that
/// out before the unit starts.
pub fn run_check(
    resolved: &ResolvedConfig,
    instance: &InstanceConfig,
    sync_port: i32,
    tls: Option<&TlsSettings>,
    sync_only: bool,
) -> bool {
    let instance_root = Path::new(&instance.path);
    let data_dir = resolve_package_data_dir(instance);
    let tes3mp_dir = instance_tes3mp_dir(instance_root);
    let runtime = inspect(&tes3mp_dir);

    println!("lerevar-host --check");
    println!("  config path:    {}", resolved.path.display());
    println!("  instance:       {} ({})", instance.name, instance.id);
    println!("  instance root:  {}", instance_root.display());
    println!("  data dir:       {}", data_dir.display());
    println!(
        "  sync port:      {sync_port} ({})",
        if tls.is_some() { "https" } else { "http" }
    );
    let tls_ok = check_tls(tls);
    match &runtime {
        Ok(info) => {
            println!(
                "  tes3mp runtime: OpenMW {} at {}",
                info.version_display(),
                tes3mp_dir.display()
            );
            match find_tes3mp_server_exe(&tes3mp_dir) {
                Ok(path) => {
                    println!("  tes3mp server:  found ({})", path.display());
                    if let Some(why) = server_cannot_start(&path) {
                        println!("  WARNING: {why}");
                    }
                }
                Err(error) => {
                    println!("  tes3mp server:  UNUSABLE, only --sync-only would run ({error})")
                }
            }
            println!("  tes3mp build:   {}", announced_build(&tes3mp_dir));
            let missing = info.missing_required();
            if !missing.is_empty() {
                println!("  runtime gaps:   missing {}", missing.join(", "));
            }
            for warning in &info.warnings {
                println!("  runtime note:   {warning}");
            }
        }
        Err(err) => println!("  tes3mp runtime: {err}"),
    }
    match instance.runtime_hint.clone().map(normalize_runtime_hint) {
        Some(Ok(RuntimeHint {
            source: RuntimeSource::GithubRelease { repo, tag, .. },
            platform_assets,
        })) => {
            let tag = if tag.is_empty() { "(no tag)" } else { &tag };
            println!("  runtime hint:   suggests {repo} {tag} to players");
            for (platform, asset) in [
                ("windows", platform_assets.windows.as_deref()),
                ("linux", platform_assets.linux.as_deref()),
                ("macos", platform_assets.macos.as_deref()),
            ] {
                if let Some(asset) = asset {
                    println!("  runtime asset:  {platform} players download {asset}");
                }
            }
        }
        // `normalize_runtime_hint` only ever returns a `GithubRelease`.
        Some(Ok(_)) => unreachable!("a normalized hint is always a github release"),
        Some(Err(err)) => println!("  runtime hint:   IGNORED ({err})"),
        None => {}
    }
    match load_download_page(&data_dir) {
        Ok(Some(page)) => println!("  download page:  points players to {page}"),
        Ok(None) => {}
        Err(err) => println!("  download page:  IGNORED ({err})"),
    }

    let password = server_password(resolved, instance_root);
    match &password {
        Ok(password) if password.is_empty() => {
            println!("  password:       none, so anyone who finds this server can join")
        }
        Ok(_) => println!("  password:       set"),
        Err(error) => println!("  ERROR: {error}"),
    }

    let root_ok = instance_root.is_dir();
    let data_ok = data_dir.is_dir();

    let has_load_order = data_ok && load_order_path(&data_dir).exists();
    if has_load_order {
        match load_load_order(&data_dir) {
            Ok(load_order) => {
                let enabled = load_order.entries.iter().filter(|e| e.enabled).count();
                let plugins: usize = load_order
                    .entries
                    .iter()
                    .filter(|e| e.enabled)
                    .map(|e| e.plugins.iter().filter(|p| p.enabled).count())
                    .sum();
                println!(
                    "  load order:     {} package(s), {enabled} enabled, {plugins} plugin(s)",
                    load_order.entries.len()
                );
                match resolve_load_order(&data_dir, &load_order) {
                    Ok(resolved) => {
                        if let Some(warning) =
                            missing_game_files_warning(&resolved.content, &data_dir)
                        {
                            println!("  WARNING: {warning}");
                        }
                    }
                    Err(err) => println!("  load order:     UNUSABLE ({err})"),
                }
            }
            Err(err) => println!("  load order:     UNREADABLE ({err})"),
        }
    } else if data_ok {
        println!(
            "  load order:     missing ({}) — run with --scan",
            load_order_path(&data_dir).display()
        );
    }

    if data_ok {
        match load_manifest(&data_dir) {
            Ok(manifest) => println!(
                "  manifest:       {} package(s), {:.1} MiB, generated {}",
                manifest.packages.len(),
                manifest.total_download_bytes as f64 / (1024.0 * 1024.0),
                manifest.generated_at
            ),
            // Not a failure on its own: a normal run rebuilds it from the
            // load order before hosting.
            Err(_) => println!(
                "  manifest:       none yet ({}) — a run rebuilds it",
                manifest_path(&data_dir).display()
            ),
        }
    }

    if !root_ok {
        println!("  ERROR: instance root does not exist");
    }
    if !data_ok {
        println!("  ERROR: data dir does not exist");
    }
    if data_ok && !has_load_order {
        println!("  ERROR: no load order to build a manifest from");
    }

    let ports_ok = check_game_ports(
        resolved.config.game_ports.as_deref(),
        resolved.config.root_path.as_deref(),
    );
    let fence = check_fence(resolved, instance_root, &data_dir, tls);
    for line in script_lines(&ScriptSources::of_host(&data_dir)) {
        println!("{line}");
    }
    let servers_fence = fence.clone().unwrap_or_default();
    print_servers(resolved, instance, &data_dir, sync_only, servers_fence);

    let ok = root_ok
        && data_ok
        && has_load_order
        && tls_ok
        && ports_ok
        && fence.is_some()
        && password.is_ok();
    println!("  result:         {}", if ok { "OK" } else { "FAILED" });
    ok
}

/// Prints the range of ports for more servers. `true` when it is one, or is not
/// set.
fn check_game_ports(game_ports: Option<&str>, root_path: Option<&str>) -> bool {
    let Some(game_ports) = game_ports else {
        return true;
    };
    match parse_game_ports(game_ports) {
        Ok(ports) => {
            println!(
                "  game ports:     {} to {}, for the servers that co-admins make",
                ports.start(),
                ports.end()
            );
            if root_path.is_none_or(str::is_empty) {
                println!(
                    "  more servers:   co-admins can make none, until the config names a folder \
                     for them, as in \"rootPath\": \"/srv/lerevar\""
                );
            }
            true
        }
        Err(error) => {
            println!("  ERROR: {error}");
            false
        }
    }
}

/// Prints whether game servers run in a fence, and why not. `None` when the config says
/// nothing that can be used about it.
fn check_fence(
    resolved: &ResolvedConfig,
    first_root: &Path,
    first_data_dir: &Path,
    tls: Option<&TlsSettings>,
) -> Option<Fence> {
    let tls_files = tls.map(TlsSettings::files).unwrap_or_default();
    let settings = match fence_settings(resolved, first_data_dir, tls_files) {
        Ok(settings) => settings,
        Err(error) => {
            println!("  ERROR: {error}");
            return None;
        }
    };
    let fence = Fence::try_out(settings);
    match fence.why_not() {
        None => {
            println!("  fence:          works, game servers run away from the rest of the host")
        }
        Some(why) if fence.is_unwanted() => println!("  fence:          none ({why})"),
        Some(why) => println!("  fence:          NONE, game servers would run without ({why})"),
    }
    if let Some(open) = fence.openings() {
        println!("  fence opened:   {open}");
    }
    for note in fence_notes(&fence, first_root) {
        println!("  fence note:     {note}");
    }
    Some(fence)
}

/// How many repositories co-admins may choose server scripts from, and what is wrong.
fn script_lines(sources: &ScriptSources) -> Vec<String> {
    let listed = match sources.states() {
        Ok(listed) => listed,
        Err(error) => {
            return vec![format!(
                "  scripts:        UNREADABLE, none approved ({error})"
            )]
        }
    };
    let mut lines = vec![match listed.len() {
        0 => "  scripts:        no source approved, so co-admins can choose none".to_string(),
        1 => "  scripts:        1 source approved".to_string(),
        many => format!("  scripts:        {many} sources approved"),
    }];
    lines.extend(lacking().map(|why| format!("  scripts note:   {why}")));
    let faulty = listed
        .into_iter()
        .filter_map(|source| Some((source.address, source.error?)));
    lines.extend(faulty.map(|(address, error)| format!("  scripts note:   {address}: {error}")));
    lines
}

/// What keeps the server in `root` from starting in the fence, or its owner may miss there.
fn fence_notes(fence: &Fence, root: &Path) -> Vec<String> {
    match fence.dead_links(root) {
        Ok(links) => {
            let links = links.iter().map(|link| link.display());
            links
                .map(|link| format!("{link} leads nowhere for the game server"))
                .collect()
        }
        Err(why) => vec![format!("THE GAME SERVER WOULD NOT START ({why})")],
    }
}

/// How long the other servers' folders may take to answer, all together. A unit
/// runs the check before the daemon, and one of those servers must not keep the
/// first from running.
const LOOK_LIMIT: Duration = Duration::from_secs(10);

/// Prints what a run would do with each server of a host that has a list of them.
fn print_servers(
    resolved: &ResolvedConfig,
    first: &InstanceConfig,
    first_data_dir: &Path,
    sync_only: bool,
    fence: Fence,
) {
    let first_root = Path::new(&first.path);
    let (path, servers) = match Others::read(resolved, &first.id) {
        Others::NoList | Others::ByAnother(_) => return,
        Others::Unreadable(error) => {
            println!("  servers:        UNREADABLE, only the first would run ({error})");
            return;
        }
        Others::Listed { path, servers } => (path, servers),
    };
    println!("  servers:        listed in {}", path.display());
    if resolved.config.game_ports.is_none() {
        println!(
            "  more servers:   co-admins can make none, until the ports for them are open and in \
             the config, as in \"gamePorts\": \"25566-25570\""
        );
    }
    let port = match read_tes3mp_server_settings(&instance_tes3mp_dir(first_root)) {
        Ok(settings) => format!("game port {}", settings.port),
        Err(_) => "game port not known".to_string(),
    };
    println!("    /             the first server, {port}");

    let (tell, told) = mpsc::channel();
    let to_look_at = servers.iter().filter(|server| server.fate == Fate::ToHost);
    let to_look_at: Vec<_> = to_look_at.cloned().collect();
    let (first_root, first_data_dir) = (first_root.to_path_buf(), first_data_dir.to_path_buf());
    let resolved = resolved.clone();
    // Left behind if a folder never answers. The check ends the process.
    std::thread::spawn(move || {
        let mut taken = Taken::by_the_first(&first_root, &first_data_dir);
        for server in to_look_at {
            let state = match look_over(&resolved, &server, |claim| taken.add(claim), sync_only) {
                Ok((port, _)) => {
                    let mut said = format!("\"{}\", game port {port}", server.display_name);
                    for note in fence_notes(&fence, &server.root) {
                        said += &format!("\n                  {note}");
                    }
                    said
                }
                Err(why) => would_not_run(&why),
            };
            if tell.send(state).is_err() {
                return;
            }
        }
    });
    let deadline = Instant::now() + LOOK_LIMIT;
    let mut unanswered = false;
    for server in &servers {
        let state = match &server.fate {
            Fate::ToHost => {
                let left = deadline.saturating_duration_since(Instant::now());
                let state = if unanswered {
                    None
                } else {
                    told.recv_timeout(left).ok()
                };
                unanswered = state.is_none();
                state.unwrap_or_else(|| {
                    format!(
                        "NOT LOOKED AT (its folder, or that of a server before it, did not answer \
                         within {} seconds)",
                        LOOK_LIMIT.as_secs()
                    )
                })
            }
            Fate::Refused(why) => would_not_run(why),
            Fate::Removed => "removed".to_string(),
            Fate::NameTaken => {
                println!("    {}", repeated(&server.name));
                continue;
            }
        };
        println!("    /{:<12} {state}", server.name);
    }
}

fn would_not_run(why: &str) -> String {
    format!("WOULD NOT RUN ({why})")
}

/// The password this instance is hosted with. An error says what the owner of a
/// host without the app can do about a missing one.
pub fn server_password(resolved: &ResolvedConfig, instance_root: &Path) -> Result<String, String> {
    let allow_open = resolved.config.allow_servers_without_password;
    password_to_host_with(allow_open, instance_root).map_err(|error| {
        format!(
            "{error} It is `password` under [General] in tes3mp-server-default.cfg. To host \
             without one, put \"allowServersWithoutPassword\": true in {}.",
            resolved.path.display()
        )
    })
}

/// Which build players will be told this host runs.
fn announced_build(tes3mp_dir: &Path) -> String {
    match server_build(tes3mp_dir) {
        Some(build) => build.to_string(),
        None => "not known, so players are told nothing about it (the second line of \
                 resources/version, beside the server program, holds no commit hash)"
            .to_string(),
    }
}

/// Loads the configured certificate and key and prints what they say. `true`
/// when TLS is either not configured or fully usable.
fn check_tls(tls: Option<&TlsSettings>) -> bool {
    let Some(settings) = tls else {
        return true;
    };
    println!("  tls cert:       {}", settings.cert_path.display());
    println!("  tls key:        {}", settings.key_path.display());
    match settings.load() {
        Ok(loaded) => {
            println!("  tls identity:   {}", loaded.leaf.describe());
            if let Some(days) = loaded.leaf.expiring_soon() {
                if days < 0 {
                    println!("  tls expiry:     EXPIRED — renew and restart the daemon");
                } else {
                    println!(
                        "  tls expiry:     WARNING: {days} day(s) left; a renewal only takes \
                         effect on restart"
                    );
                }
            }
            true
        }
        Err(err) => {
            println!("  tls:            UNUSABLE ({err})");
            println!("  ERROR: TLS is configured but the certificate or key cannot be served");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::tests::{scratch, self_signed_pair, Scratch};
    use lerevar_core::instance_data::{scan_and_merge_load_order, ProgressEmitter};

    /// The daemon goes on without one that cannot be used, so the owner hears of it here.
    #[test]
    fn a_list_of_script_sources_that_cannot_be_used_is_said() {
        let dir = scratch("script-sources");
        let sources = ScriptSources::of_host(&dir.0.join("data"));
        assert!(script_lines(&sources)[0].contains("no source approved"));
        std::fs::create_dir_all(dir.0.join("data/.lerevar")).unwrap();
        std::fs::write(sources.list_path(), "{").unwrap();
        let said = script_lines(&sources).join("\n");
        assert!(
            said.contains("UNREADABLE") && said.contains("script-sources.json"),
            "{said}"
        );
    }

    /// A hostable instance on disk plus the config that points at it — the
    /// minimum `run_check` needs to reach a verdict, so that the only thing
    /// varying between a test's assertions is what the test changes.
    fn hostable_fixture(label: &str) -> (Scratch, ResolvedConfig) {
        let dir = scratch(label);
        let instance_root = dir.0.join("instance");
        let data_dir = instance_root.join("data");
        std::fs::create_dir_all(data_dir.join("ModA")).unwrap();
        std::fs::write(data_dir.join("ModA/plugin.esp"), b"payload").unwrap();
        write_server_cfg(&instance_root, "secret");

        let mut no_progress: Option<ProgressEmitter> = None;
        scan_and_merge_load_order(&data_dir, &mut no_progress).expect("scan");

        let config_path = dir.0.join("config.json");
        std::fs::write(
            &config_path,
            format!(
                r#"{{
                  "onboardingComplete": true,
                  "ownedInstances": [
                    {{
                      "id": "host-1",
                      "name": "Host",
                      "description": "",
                      "path": {root},
                      "dataDir": {data}
                    }}
                  ],
                  "syncedInstances": null,
                  "rootPath": {rootdir},
                  "syncPort": 25567
                }}"#,
                root = serde_json::to_string(&instance_root.to_string_lossy()).unwrap(),
                data = serde_json::to_string(&data_dir.to_string_lossy()).unwrap(),
                rootdir = serde_json::to_string(&dir.0.to_string_lossy()).unwrap(),
            ),
        )
        .unwrap();

        let resolved =
            crate::config::resolve_and_load_config(Some(&config_path)).expect("config loads");
        (dir, resolved)
    }

    fn write_server_cfg(instance_root: &Path, password: &str) {
        let tes3mp_dir = instance_tes3mp_dir(instance_root);
        std::fs::create_dir_all(&tes3mp_dir).unwrap();
        std::fs::write(
            tes3mp_dir.join("tes3mp-server-default.cfg"),
            format!("[General]\nport = 25565\npassword = {password}\n"),
        )
        .unwrap();
    }

    /// `ExecStartPre` runs the check, so a unit with an open server fails with a
    /// line that says what to change, in which file.
    #[test]
    fn check_refuses_an_open_server_unless_the_config_allows_it() {
        let (dir, mut resolved) = hostable_fixture("check-password");
        write_server_cfg(&dir.0.join("instance"), "");
        let instance = resolved.config.owned_instances.as_ref().unwrap()[0].clone();

        assert!(!run_check(&resolved, &instance, 25567, None, false));
        let error = server_password(&resolved, Path::new(&instance.path)).unwrap_err();
        assert!(
            error.contains(&resolved.path.display().to_string()),
            "{error}"
        );

        resolved.config.allow_servers_without_password = true;
        assert!(run_check(&resolved, &instance, 25567, None, false));
    }

    #[test]
    fn check_names_the_build_it_will_announce() {
        let dir = scratch("check-build");
        let install = dir.0.join("TES3MP");
        std::fs::create_dir_all(install.join("resources")).unwrap();
        std::fs::write(install.join("tes3mp-server"), "").unwrap();
        std::fs::write(install.join("resources/version"), "0.47.0\n68954091c5\n").unwrap();
        assert_eq!(announced_build(&dir.0), "68954091c5");

        std::fs::write(install.join("resources/version"), "0.47.0\n").unwrap();
        assert!(announced_build(&dir.0).starts_with("not known"));
    }

    /// `--check` with the TLS flags loads the pair and passes; a certificate
    /// it cannot load fails the check, so `ExecStartPre` catches it before the
    /// unit binds anything.
    #[test]
    fn check_validates_the_tls_pair_it_was_given() {
        let (dir, resolved) = hostable_fixture("check");
        let instance = &resolved.config.owned_instances.as_ref().unwrap()[0];

        assert!(
            run_check(&resolved, instance, 25567, None, false),
            "the fixture must pass without TLS, or the TLS assertions mean nothing"
        );

        let (settings, _) = self_signed_pair(&dir.0);
        assert!(
            run_check(&resolved, instance, 25567, Some(&settings), false),
            "a loadable certificate and key must not fail the check"
        );

        let broken = crate::tls::TlsSettings {
            cert_path: dir.0.join("absent.pem"),
            key_path: settings.key_path.clone(),
        };
        assert!(
            !run_check(&resolved, instance, 25567, Some(&broken), false),
            "a certificate that cannot be loaded must fail the check"
        );
    }
}
