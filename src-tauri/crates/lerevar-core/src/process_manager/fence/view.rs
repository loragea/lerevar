//! What a program in the fence sees of the host: everything that is not named here is not
//! there.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use super::{FenceSettings, TrialFolders};
use crate::instance_setup::{
    find_server_defaults_cfg, instance_tes3mp_dir, is_listed_publicly, server_home,
};
use crate::process_manager::profile::PROFILE_DIR_NAME;
use crate::server_scripts::sets::PLACE;

/// Programs and their libraries. On most systems all but the first lead into it.
const PROGRAMS: [&str; 7] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32",
];

/// Where libraries are, which of several programs a name means, and the time zone.
const FOR_PROGRAMS: [&str; 3] = ["/etc/ld.so.cache", "/etc/alternatives", "/etc/localtime"];

/// For a server that has to find another host by its name.
const FOR_NAMES: [&str; 3] = ["/etc/resolv.conf", "/etc/hosts", "/etc/nsswitch.conf"];

/// For one that checks certificates, on Debian, Fedora and Arch.
const FOR_CERTIFICATES: [&str; 4] = [
    "/etc/ssl/certs",
    "/etc/pki/tls/certs",
    "/etc/pki/ca-trust/extracted",
    "/etc/ca-certificates/extracted",
];

const DEVICES: [&str; 5] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];

/// As many as Linux itself follows in one path.
const MOST_LINKS: usize = 40;

/// How many folders are looked into for links that lead out of the view.
const MOST_FOLDERS: usize = 20_000;

/// Some builds have a start script that lets the game write its settings and logs here,
/// beside the program, whatever it is told. In the fence this is the server's `profile`.
const PROFILE_OF_THE_BUILD: &str = "userprofile";

/// That folder, for a server whose program is `exe`, when its start script uses it.
pub(super) fn profile_of_the_build(exe: &Path) -> Option<PathBuf> {
    let mut start = Vec::new();
    let file = std::fs::File::open(exe).ok()?;
    file.take(64 * 1024).read_to_end(&mut start).ok()?;
    let start = String::from_utf8_lossy(&start);
    let named = start.starts_with("#!") && start.contains(PROFILE_OF_THE_BUILD);
    named.then(|| exe.with_file_name(PROFILE_OF_THE_BUILD))
}

/// What is shown is in its real place, and the links that lead there are made again.
#[derive(Debug, Default)]
pub(super) struct View {
    /// What is shown, and whether it can be written.
    shown: BTreeMap<PathBuf, bool>,
    /// What is seen in a place where something else is.
    instead: BTreeMap<PathBuf, PathBuf>,
    links: BTreeMap<PathBuf, PathBuf>,
    for_a_trial: bool,
}

impl View {
    /// What any program needs to run at all.
    pub(super) fn of_programs() -> Self {
        let mut view = Self::default();
        for path in PROGRAMS.iter().chain(&FOR_PROGRAMS) {
            view.show_if_there(path);
        }
        view
    }

    /// What a program sees that is not a server.
    pub(super) fn of_a_tool(tool: &super::Tool) -> Result<Self, String> {
        let mut view = Self::of_programs();
        if tool.network {
            let more = FOR_NAMES.iter().chain(&FOR_CERTIFICATES);
            more.for_each(|path| view.show_if_there(path));
        }
        view.show(tool.folder, tool.writes)?;
        for path in tool.reads {
            view.show(path, false)?;
        }
        Ok(view)
    }

    /// What the server in `instance_root` sees, whose program is `exe`.
    pub(super) fn of_server(
        instance_root: &Path,
        exe: &Path,
        settings: &FenceSettings,
    ) -> Result<Self, String> {
        let mut view = Self::of_programs();
        let tes3mp = instance_tes3mp_dir(instance_root);
        if settings.tcp || is_listed_publicly(&tes3mp) {
            FOR_NAMES.iter().for_each(|path| view.show_if_there(path));
        }
        if settings.tcp {
            let certificates = FOR_CERTIFICATES.iter();
            certificates.for_each(|path| view.show_if_there(path));
        }

        view.show(&tes3mp, false)?;
        view.show(exe.parent().unwrap_or(&tes3mp), false)?;
        if let Some(home) = server_home(&tes3mp) {
            view.show(&home, false)?;
            // With `requiredDataFiles.json` in it. A mount that cannot be written would be
            // gone from there as soon as the daemon puts a new one in its place.
            view.show(&home.join("data"), true)?;
        }
        // It is made before the first start.
        let profile = instance_root.join(PROFILE_DIR_NAME);
        if profile.exists() {
            let profile = view.show(&profile, true)?;
            if let Some(of_the_build) = profile_of_the_build(exe).filter(|path| path.exists()) {
                let place = view.show(&of_the_build, true)?;
                view.instead.insert(place, profile);
            }
        }
        for folder in &settings.write {
            view.show(folder, true)?;
        }

        view.is_decided_by_the_owner(&tes3mp)?;
        // The tokens of its co-admins are in this server's folder.
        let root = instance_root.canonicalize();
        let root = root.map_err(|error| format!("{}: {error}", instance_root.display()))?;
        match view.shown.keys().find(|shown| root.starts_with(shown)) {
            Some(shown) => Err(format!(
                "The game would see {}, and with it all that belongs to this server. See where \
                 `home` in its cfg and the links in its TES3MP folder lead.",
                shown.display()
            )),
            None => Ok(view),
        }
    }

    /// Shows the server scripts that co-admins chose. They lie where the tokens are, so they
    /// are seen in a place of their own.
    pub(super) fn show_scripts(&mut self, folder: &Path) -> Result<(), String> {
        self.show_instead(PathBuf::from(PLACE), folder, false)
    }

    /// Has the server write to `own`, and to nothing of the real one or of its owner.
    pub(super) fn is_for_a_trial(
        &mut self,
        instance_root: &Path,
        exe: &Path,
        own: &TrialFolders,
    ) -> Result<(), String> {
        self.for_a_trial = true;
        self.shown
            .values_mut()
            .for_each(|writable| *writable = false);
        let tes3mp = instance_tes3mp_dir(instance_root);
        let home = server_home(&tes3mp).ok_or("The server's cfg does not say where its home is")?;
        let real = |path: &Path| {
            let real = path.canonicalize();
            real.map_err(|error| format!("Cannot use {}: {error}", path.display()))
        };
        self.show_instead(real(&home.join("data"))?, &own.data, true)?;
        let profile = instance_root.join(PROFILE_DIR_NAME);
        self.show_instead(real(&profile)?, &own.profile, true)?;
        if let Some(of_the_build) = profile_of_the_build(exe).filter(|path| path.exists()) {
            self.show_instead(real(&of_the_build)?, &own.profile, true)?;
        }
        self.show_instead(real(&find_server_defaults_cfg(&tes3mp)?)?, &own.cfg, false)
    }

    /// Shows `what` in the place `at`, whatever is there.
    fn show_instead(&mut self, at: PathBuf, what: &Path, writable: bool) -> Result<(), String> {
        let real = what.canonicalize();
        let real = real.map_err(|error| format!("Cannot use {}: {error}", what.display()))?;
        self.shown.insert(at.clone(), writable);
        self.instead.insert(at, real);
        Ok(())
    }

    /// What the server sees next time must not be up to its scripts. They could change it
    /// through a link, or through the cfg, where `home` is, if those lay in a folder that
    /// they write, as one that the owner has opened.
    fn is_decided_by_the_owner(&self, tes3mp: &Path) -> Result<(), String> {
        let cfg = find_server_defaults_cfg(tes3mp).and_then(|cfg| {
            let real = cfg.canonicalize();
            real.map_err(|error| format!("{}: {error}", cfg.display()))
        });
        let cfg = cfg.ok();
        let mut deciding = self.links.keys().chain(&cfg);
        match deciding.find(|path| self.is_writable(path)) {
            Some(path) => Err(format!(
                "Server scripts could change {}, which decides what the game server sees of this \
                 host. Open another folder with \"gameServerFence\", one without this in it.",
                path.display()
            )),
            None => Ok(()),
        }
    }

    /// Shows what `path` leads to, there and at `path`, and returns where that is.
    fn show(&mut self, path: &Path, writable: bool) -> Result<PathBuf, String> {
        let path = std::path::absolute(path)
            .map_err(|error| format!("Cannot use {}: {error}", path.display()))?;
        let mut ahead = parts(&path);
        let mut at = PathBuf::from("/");
        let mut links = 0;
        while let Some(part) = ahead.pop_front() {
            if part == ".." {
                at.pop();
                continue;
            }
            let next = at.join(&part);
            let cannot = |error| format!("Cannot use {}: {error}", next.display());
            if !std::fs::symlink_metadata(&next)
                .map_err(cannot)?
                .is_symlink()
            {
                at = next;
                continue;
            }
            links += 1;
            if links > MOST_LINKS {
                return Err(format!("{} leads in a circle", path.display()));
            }
            let target = std::fs::read_link(&next).map_err(cannot)?;
            if target.is_absolute() {
                at = PathBuf::from("/");
            }
            for part in parts(&target).into_iter().rev() {
                ahead.push_front(part);
            }
            self.links.insert(next, target);
        }
        let is_new = !self.shows(&at) || self.is_writable(&at) != writable;
        if is_new {
            self.shown.insert(at.clone(), writable);
        }
        Ok(at)
    }

    fn show_if_there(&mut self, path: &str) {
        if Path::new(path).exists() {
            let _ = self.show(Path::new(path), false);
        }
    }

    fn holder(&self, path: &Path) -> Option<bool> {
        let mut above = path.ancestors();
        above.find_map(|above| self.shown.get(above).copied())
    }

    fn shows(&self, path: &Path) -> bool {
        self.holder(path).is_some()
    }

    fn is_writable(&self, path: &Path) -> bool {
        self.holder(path) == Some(true)
    }

    /// The arguments for `bwrap`. What is made for the view itself cannot be written, or a
    /// script could fill the host's memory there. `/tmp` and `/dev/shm` have a limit, and are
    /// not there for a `bwrap` that knows none.
    pub(super) fn arguments(&self, with_scratch: bool) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = Vec::new();
        let mut add = |option: &str, paths: &[&Path]| {
            arguments.push(option.into());
            arguments.extend(paths.iter().map(|path| path.as_os_str().to_owned()));
        };
        if self.for_a_trial {
            add("--unshare-net", &[]);
            // With the thread that starts it, which waits for its end. So a host that is
            // killed leaves none behind.
            add("--die-with-parent", &[]);
        }
        // First, since a server may lie in there.
        if with_scratch {
            for folder in ["/dev/shm", "/tmp"] {
                add("--size", &[Path::new(super::SCRATCH_BYTES)]);
                add("--tmpfs", &[Path::new(folder)]);
            }
        }
        // In the order of their paths, so that a folder comes before what is in it.
        for (path, writable) in &self.shown {
            let option = if *writable { "--bind" } else { "--ro-bind" };
            add(option, &[self.instead.get(path).unwrap_or(path), path]);
        }
        for (link, target) in &self.links {
            if !self.shows(link) {
                add("--symlink", &[target, link]);
            }
        }
        for device in DEVICES.map(Path::new) {
            add("--dev-bind", &[device, device]);
        }
        add("--remount-ro", &[Path::new("/")]);
        arguments
    }

    /// The links in `folder` that lead to nothing in the fence, and to something outside.
    /// What scripts write is left out: those links are theirs.
    pub(super) fn dead_links(&self, folder: &Path) -> Vec<PathBuf> {
        let Ok(folder) = folder.canonicalize() else {
            return Vec::new();
        };
        let mut dead = Vec::new();
        let mut ahead = VecDeque::from([folder]);
        let mut seen = 0;
        while let Some(folder) = ahead.pop_front() {
            seen += 1;
            if seen > MOST_FOLDERS {
                break;
            }
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let (path, kind) = (entry.path(), entry.file_type());
                if self.is_writable(&path) {
                    continue;
                }
                if kind.as_ref().is_ok_and(|kind| kind.is_dir()) {
                    ahead.push_back(path);
                } else if kind.is_ok_and(|kind| kind.is_symlink())
                    && path.canonicalize().is_ok_and(|real| !self.shows(&real))
                {
                    dead.push(path);
                }
            }
        }
        dead
    }
}

fn parts(path: &Path) -> VecDeque<OsString> {
    path.components()
        .filter(|part| matches!(part, Component::Normal(_) | Component::ParentDir))
        .map(|part| part.as_os_str().to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A host with the server `friday`, whose cfg has `home`.
    fn host(label: &str, home: &str) -> Scratch {
        let name = format!("lerevar-view-{label}-{}", std::process::id());
        let dir = std::env::temp_dir().canonicalize().unwrap().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["friday/tes3mp/server/data", "friday/data", "other/data"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let cfg = format!("[Plugins]\nhome = {home}\n");
        std::fs::write(dir.join("friday/tes3mp/tes3mp-server-default.cfg"), cfg).unwrap();
        Scratch(dir)
    }

    fn view(host: &Scratch, open: &[&str]) -> Result<View, String> {
        let settings = FenceSettings {
            write: open.iter().map(|folder| host.0.join(folder)).collect(),
            tcp: false,
        };
        let root = host.0.join("friday");
        View::of_server(&root, &root.join("tes3mp/tes3mp-server"), &settings)
    }

    #[test]
    fn a_server_never_sees_the_folder_that_its_tokens_are_in() {
        for (at, home) in ["../..", "..", "../../../"].iter().enumerate() {
            let host = host(&format!("tokens-{at}"), home);
            assert!(view(&host, &[]).is_err(), "{home}");
        }
        let host = host("sound", "./server");
        let view = view(&host, &[]).unwrap();
        assert!(!view.shows(&host.0.join("friday/data")));
        assert!(!view.is_writable(&host.0.join("friday/tes3mp")));
        assert!(view.is_writable(&host.0.join("friday/tes3mp/server/data")));
    }

    /// A script would put a link to anything on the host there, and have it at the next
    /// start.
    #[test]
    fn scripts_do_not_decide_what_they_see() {
        let host = host("decide", "./server");
        let at = |path: &str| host.0.join(path);
        std::fs::create_dir_all(at("friday/tes3mp/server/scripts/custom")).unwrap();
        assert!(view(&host, &["friday/tes3mp/server/scripts/custom"]).is_ok());
        let why = view(&host, &["friday/tes3mp"]).unwrap_err();
        assert!(why.contains("tes3mp-server-default.cfg"), "{why}");

        // One that is opened lies in another one.
        symlink(at("other"), at("friday/tes3mp/server/scripts/custom/more")).unwrap();
        let more = "friday/tes3mp/server/scripts/custom/more";
        for open in [
            ["friday/tes3mp/server/scripts/custom", more],
            [more, "friday/tes3mp/server/scripts/custom"],
        ] {
            let why = view(&host, &open).unwrap_err();
            assert!(why.contains("custom/more"), "{why}");
        }
        // By itself it is the owner's.
        assert!(view(&host, &[more]).unwrap().is_writable(&at("other/data")));

        std::fs::remove_dir(at("friday/tes3mp/server/data")).unwrap();
        symlink("../../../other", at("friday/tes3mp/server/data")).unwrap();
        assert!(view(&host, &[]).unwrap().is_writable(&at("other/data")));
        let why = view(&host, &["friday/tes3mp/server"]).unwrap_err();
        assert!(why.contains("server/data"), "{why}");
    }
}
