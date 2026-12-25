use super::*;
use crate::instance_data::{checksum, ManifestPackage, PackageKind, ResolvedOpenMwConfig};
use crate::instance_settings::InstanceSettings;
use crate::reporter::CollectingEventSink;
use crate::sync_client::sync_state::{
    hash_file_checksum, instance_sync_status, load_sync_state, FileLook,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read as _, Write as _};

fn empty_manifest(packages: Vec<ManifestPackage>) -> LerevarManifest {
    LerevarManifest {
        version: 1,
        instance_id: "test".into(),
        instance_name: "test".into(),
        generated_at: "2026-01-01T00:00:00Z".into(),
        base_game_data: None,
        packages,
        resolved: ResolvedOpenMwConfig {
            encoding: "win1252".into(),
            data_paths: vec![],
            content: vec![],
            archives: vec![],
        },
        total_download_bytes: 0,
        tes3mp_server_port: 25565,
        tes3mp_server_password: String::new(),
        required_data_files: vec![],
        instance_settings: InstanceSettings::default(),
    }
}

fn sample_package(id: &str, relative_dir: &str, files: Vec<ManifestFileEntry>) -> ManifestPackage {
    let total_size_bytes = files.iter().map(|file| file.size).sum();
    ManifestPackage {
        id: id.to_string(),
        name: id.to_string(),
        kind: PackageKind::Mod,
        relative_dir: relative_dir.to_string(),
        priority: 0,
        tree_checksum: "sha256:tree".to_string(),
        total_size_bytes,
        file_count: files.len() as u32,
        files,
        plugins: vec![],
    }
}

#[test]
fn skips_files_recorded_in_sync_state() {
    let data_dir =
        std::env::temp_dir().join(format!("lerevar-download-test-{}", uuid::Uuid::new_v4()));
    let lerevar_dir = data_dir.join(".lerevar");
    fs::create_dir_all(&lerevar_dir).unwrap();

    let path = data_dir.join("mods/foo/done.txt");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"verified").unwrap();
    let entry = ManifestFileEntry {
        path: "done.txt".to_string(),
        size: 8,
        checksum: hash_file_checksum(&path).unwrap(),
    };
    let manifest = empty_manifest(vec![sample_package(
        "pkg-1",
        "mods/foo",
        vec![entry.clone()],
    )]);

    let mut state_file = load_sync_state(&data_dir, &manifest).unwrap();
    state_file.note("pkg-1", &entry, FileLook::at(&path).unwrap());
    crate::sync_client::sync_state::save_sync_state_file(&data_dir, &state_file).unwrap();

    let state = SharedSyncState::load(&data_dir, &manifest).unwrap();
    let completed = state.completed_snapshot();
    let jobs =
        collect_download_jobs(&data_dir, &manifest, "127.0.0.1", 8080, false, &completed).unwrap();
    assert!(jobs.is_empty());

    let _ = fs::remove_dir_all(&data_dir);
}

/// A host that answers each request, by its number and the byte it asks from, with what it
/// is told to, and hangs up.
struct Host {
    port: u16,
    asked: Arc<Mutex<Vec<Option<usize>>>>,
}

impl Host {
    fn new(answer: impl Fn(usize, Option<usize>) -> Vec<u8> + Send + 'static) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap().to_lowercase();
                let from = request
                    .lines()
                    .find_map(|line| line.strip_prefix("range: bytes=")?.strip_suffix('-'))
                    .map(|from| from.parse().unwrap());
                let number = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(from);
                    seen.len() - 1
                };
                // A client that has heard enough hangs up first.
                let _ = stream.write_all(&answer(number, from));
            }
        });
        Self { port, asked }
    }

    fn asked(&self) -> Vec<Option<usize>> {
        self.asked.lock().unwrap().clone()
    }
}

/// The whole file, of which the first `sent` bytes arrive.
fn whole(file: &[u8], sent: usize) -> Vec<u8> {
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", file.len());
    [head.as_bytes(), &file[..sent.min(file.len())]].concat()
}

/// The file from byte `from`, of which the first `sent` bytes arrive.
fn rest(file: &[u8], from: usize, sent: usize) -> Vec<u8> {
    let (length, last) = (file.len(), file.len() - 1);
    let head = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\n\
         Content-Range: bytes {from}-{last}/{length}\r\n\r\n",
        length - from
    );
    [
        head.as_bytes(),
        &file[from..from.saturating_add(sent).min(length)],
    ]
    .concat()
}

/// As a host does that knows ranges.
fn asked_for(file: &[u8], from: Option<usize>, sent: usize) -> Vec<u8> {
    from.map_or_else(|| whole(file, sent), |from| rest(file, from, sent))
}

fn status(line: &str) -> Vec<u8> {
    format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\n\r\n").into_bytes()
}

const ALL: usize = usize::MAX;
const SHORT: Duration = Duration::from_millis(1);

fn lists(file: &[u8]) -> LerevarManifest {
    let entry = ManifestFileEntry {
        path: "Textures/sky.dds".to_string(),
        size: file.len() as u64,
        checksum: format!("sha256:{}", checksum::hex_encode(Sha256::digest(file))),
    };
    let mut manifest = empty_manifest(vec![sample_package("pkg", "Sky", vec![entry])]);
    manifest.total_download_bytes = file.len() as u64;
    manifest
}

/// A player who wants one file of a mod.
struct Player {
    folder: PathBuf,
    sink: Arc<CollectingEventSink>,
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Player {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("lerevar-part-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&folder).unwrap();
        Self {
            folder,
            sink: Arc::default(),
        }
    }

    async fn sync(
        &self,
        host: &Host,
        file: &[u8],
        pauses: &'static [Duration],
    ) -> Result<DownloadOutcome, String> {
        let sink = self.sink.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.sync_until(host, file, pauses, sink, cancel).await
    }

    async fn sync_until(
        &self,
        host: &Host,
        file: &[u8],
        pauses: &'static [Duration],
        sink: Arc<dyn EventSink>,
        cancel: Arc<AtomicBool>,
    ) -> Result<DownloadOutcome, String> {
        let manifest = lists(file);
        let run = download_with_pauses(
            sink,
            "test",
            "127.0.0.1",
            host.port,
            None,
            &self.folder,
            &manifest,
            false,
            cancel,
            pauses,
        );
        let limit = Duration::from_secs(60);
        tokio::time::timeout(limit, run).await.expect("it ends")
    }

    /// Every file in the mod's folder, with what is in it.
    fn has(&self) -> Vec<(String, Vec<u8>)> {
        let files = fs::read_dir(self.folder.join("Sky/Textures")).unwrap();
        files
            .map(|file| {
                let file = file.unwrap();
                let name = file.file_name().into_string().unwrap();
                (name, fs::read(file.path()).unwrap())
            })
            .collect()
    }

    fn has_only(&self, file: &[u8]) -> bool {
        self.has() == [("sky.dds".to_string(), file.to_vec())]
    }

    fn messages(&self) -> Vec<String> {
        let events = self.sink.events();
        let said = events.iter().map(|(_, event)| event["message"].as_str());
        said.map(|said| said.unwrap().to_string()).collect()
    }
}

fn transferred(outcome: Result<DownloadOutcome, String>) -> u64 {
    match outcome.unwrap() {
        DownloadOutcome::Complete {
            bytes_transferred, ..
        } => bytes_transferred,
        DownloadOutcome::Cancelled { .. } => panic!("cancelled"),
    }
}

fn mod_file(seed: u8, size: usize) -> Vec<u8> {
    (0..size).map(|n| (n % 251) as u8 ^ seed).collect()
}

#[tokio::test]
async fn the_next_sync_goes_on_where_the_last_one_broke() {
    let file = mod_file(1, 5000);
    let sent = file.clone();
    let host =
        Host::new(move |number, from| asked_for(&sent, from, if number == 0 { 1000 } else { ALL }));
    let player = Player::new();

    let error = player.sync(&host, &file, &[]).await.err().unwrap();
    assert!(error.starts_with("Lost the connection"), "{error}");
    assert_eq!(player.has()[0].1, file[..1000]);
    assert_ne!(player.has()[0].0, "sky.dds");
    let status = instance_sync_status(&player.folder, &lists(&file)).unwrap();
    assert!(status.can_resume);
    assert_eq!((status.bytes_verified, status.percent_complete), (1000, 20));

    assert_eq!(transferred(player.sync(&host, &file, &[]).await), 4000);
    assert_eq!(host.asked(), [None, Some(1000)]);
    assert!(player.has_only(&file));
}

#[tokio::test]
async fn a_file_the_host_has_changed_is_started_anew() {
    let (old, new) = (mod_file(1, 5000), mod_file(2, 5000));
    let versions = [old.clone(), new.clone()];
    let host = Host::new(move |number, from| match number {
        0 => whole(&versions[0], 1000),
        _ => asked_for(&versions[1], from, ALL),
    });
    let player = Player::new();
    player.sync(&host, &old, &[]).await.err().unwrap();
    assert_eq!(transferred(player.sync(&host, &new, &[]).await), 5000);
    assert_eq!(host.asked(), [None, None]);
    // Nothing is left of the old one.
    assert!(player.has_only(&new));
}

#[tokio::test]
async fn pieces_that_do_not_fit_together_are_started_over_once() {
    let (file, other) = (mod_file(1, 5000), mod_file(2, 5000));
    let sent = [other.clone(), file.clone()];
    let host = Host::new(move |number, from| match number {
        0 => whole(&sent[0], 1000),
        _ => asked_for(&sent[1], from, ALL),
    });
    let player = Player::new();
    transferred(player.sync(&host, &file, &[SHORT]).await);
    assert_eq!(host.asked(), [None, Some(1000), None]);
    assert!(player.has_only(&file));

    // Whatever this one is asked for, it breaks and then does not fit.
    let host = Host::new(move |number, from| {
        asked_for(&other, from, if number % 2 == 0 { 1000 } else { ALL })
    });
    let player = Player::new();
    let error = player.sync(&host, &file, &[SHORT, SHORT, SHORT]).await;
    let error = error.err().unwrap();
    assert!(error.starts_with("Checksum mismatch"), "{error}");
    assert_eq!(host.asked().len(), 4);
    assert!(player.has().is_empty());
}

#[tokio::test]
async fn a_broken_connection_is_tried_again_and_the_player_is_told() {
    let file = mod_file(1, 5000);
    let sent = file.clone();
    let host = Host::new(move |number, from| match number {
        0 => asked_for(&sent, from, 1000),
        1 => status("503 Service Unavailable"),
        2 => Vec::new(),
        _ => asked_for(&sent, from, ALL),
    });
    let player = Player::new();
    let outcome = player.sync(&host, &file, &[SHORT, SHORT, SHORT]).await;
    assert_eq!(transferred(outcome), 5000);
    assert_eq!(host.asked(), [None, Some(1000), Some(1000), Some(1000)]);
    assert!(player.has_only(&file));
    let told = player.messages();
    let told: Vec<_> = told
        .iter()
        .filter(|it| it.contains("Trying again"))
        .collect();
    assert_eq!(told.len(), 3, "{told:?}");
}

#[tokio::test]
async fn an_answer_that_will_not_change_is_not_asked_for_again() {
    let file = mod_file(1, 5000);
    for line in ["401 Unauthorized", "403 Forbidden", "404 Not Found"] {
        let host = Host::new(move |_, _| status(line));
        let error = Player::new().sync(&host, &file, &[SHORT, SHORT]).await;
        assert!(!error.err().unwrap().starts_with("Lost"), "{line}");
        assert_eq!(host.asked().len(), 1, "{line}");
    }
    let host = Host::new(|_, _| status("503 Service Unavailable"));
    let error = Player::new().sync(&host, &file, &[SHORT, SHORT]).await;
    assert!(error.err().unwrap().starts_with("Lost the connection"));
    assert_eq!(host.asked().len(), 3);
}

#[tokio::test]
async fn a_sync_is_cancelled_during_a_pause() {
    struct CancelInPause(Arc<AtomicBool>);
    impl EventSink for CancelInPause {
        fn emit(&self, _: &'static str, event: serde_json::Value) {
            if event["message"].as_str().unwrap().contains("Trying again") {
                self.0.store(true, Ordering::Relaxed);
            }
        }
    }
    let host = Host::new(|_, _| Vec::new());
    let cancel = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(CancelInPause(cancel.clone()));
    const AN_HOUR: &[Duration] = &[Duration::from_secs(3600)];
    let player = Player::new();
    let outcome = player
        .sync_until(&host, &[1; 9], AN_HOUR, sink, cancel)
        .await;
    assert!(matches!(outcome, Ok(DownloadOutcome::Cancelled { .. })));
    assert_eq!(host.asked().len(), 1);
}

#[tokio::test]
async fn an_older_host_that_knows_no_ranges_sends_the_file_again() {
    let file = mod_file(1, 5000);
    let sent = file.clone();
    let host = Host::new(move |number, _| whole(&sent, if number == 0 { 1000 } else { ALL }));
    let player = Player::new();
    transferred(player.sync(&host, &file, &[SHORT]).await);
    assert!(player.has_only(&file));
}

#[tokio::test]
async fn a_host_that_sends_another_part_than_asked_for_is_asked_for_the_whole() {
    let file = mod_file(1, 5000);
    let sent = file.clone();
    let host = Host::new(move |number, from| match (number, from) {
        (0, _) => whole(&sent, 1000),
        (_, Some(_)) => rest(&sent, 500, ALL),
        (_, None) => whole(&sent, ALL),
    });
    let player = Player::new();
    transferred(player.sync(&host, &file, &[SHORT, SHORT]).await);
    assert_eq!(host.asked(), [None, Some(1000), None]);
    assert!(player.has_only(&file));
}

#[tokio::test]
async fn no_more_is_written_than_the_list_says() {
    let file = mod_file(1, 5000);
    let host = Host::new(|_, _| {
        // With no length given, it could go on for ever.
        [
            &b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"[..],
            &[7; 1 << 20],
        ]
        .concat()
    });
    let player = Player::new();
    let error = player.sync(&host, &file, &[SHORT]).await.err().unwrap();
    assert!(error.contains("more of Textures/sky.dds"), "{error}");
    assert_eq!(host.asked().len(), 1);
    let on_disk: usize = player.has().iter().map(|(_, bytes)| bytes.len()).sum();
    assert!(on_disk <= file.len());
}

#[tokio::test]
async fn only_real_progress_earns_more_tries() {
    let file = mod_file(1, 5 << 20);
    let sent = file.clone();
    let host = Host::new(move |_, from| asked_for(&sent, from, (1 << 20) + 1));
    let player = Player::new();
    transferred(player.sync(&host, &file, &[SHORT]).await);
    assert!(player.has_only(&file));

    let sent = file.clone();
    let host = Host::new(move |_, from| asked_for(&sent, from, 1));
    let error = Player::new().sync(&host, &file, &[SHORT, SHORT]).await;
    assert!(error.err().unwrap().starts_with("Lost the connection"));
    assert_eq!(host.asked().len(), 3);
}

#[tokio::test]
async fn nothing_is_asked_for_that_does_not_fit_on_the_disk() {
    let file = mod_file(1, 5000);
    let host = Host::new(|_, _| status("500 Internal Server Error"));
    let player = Player::new();
    let mut manifest = lists(&file);
    manifest.packages[0].files[0].size = 1 << 60;
    let run = |manifest: LerevarManifest| {
        let (sink, folder) = (player.sink.clone(), player.folder.clone());
        let (cancel, port) = (Arc::new(AtomicBool::new(false)), host.port);
        async move {
            let at = "127.0.0.1";
            download_with_pauses(
                sink,
                "test",
                at,
                port,
                None,
                &folder,
                &manifest,
                false,
                cancel,
                &[],
            )
            .await
        }
    };
    let error = run(manifest.clone()).await.err().unwrap();
    assert!(error.contains("not enough room"), "{error}");
    assert!(host.asked().is_empty());

    // One that is there already takes no room, whatever its size.
    fs::write(player.folder.join("Sky/Textures/sky.dds"), &file).unwrap();
    manifest.packages[0].files[0].size = file.len() as u64;
    assert_eq!(transferred(run(manifest).await), 0);
    assert!(host.asked().is_empty());
}

/// Two workers would write into one part, and each check only what it received itself. So
/// a file would count as checked that has something else in it.
#[tokio::test]
async fn a_file_that_is_listed_twice_is_downloaded_once() {
    let (file, other) = (mod_file(1, 5000), mod_file(2, 5000));
    let sent = file.clone();
    let host = Host::new(move |number, _| whole([&sent, &other][number.min(1)], ALL));
    let player = Player::new();
    let mut manifest = lists(&file);
    let entry = manifest.packages[0].files[0].clone();
    manifest.packages[0].files.push(entry);
    let outcome = download_with_pauses(
        player.sink.clone(),
        "test",
        "127.0.0.1",
        host.port,
        None,
        &player.folder,
        &manifest,
        false,
        Arc::new(AtomicBool::new(false)),
        &[],
    )
    .await;
    assert_eq!(transferred(outcome), 5000);
    assert_eq!(host.asked().len(), 1);
    assert!(player.has_only(&file));
}

/// The one that is listed under that name is put there while the other is still written.
#[tokio::test]
async fn a_file_that_takes_the_place_of_a_part_does_not_count_for_the_other() {
    let (sky, other) = (mod_file(1, 5000), mod_file(2, 5000));
    let player = Player::new();
    let mut manifest = lists(&sky);
    let entry = manifest.packages[0].files[0].clone();
    let place = part_path(
        &player.folder.join("Sky").join(&entry.path),
        &entry.checksum,
    );
    let name = place.file_name().unwrap().to_str().unwrap().to_string();
    let mut second = lists(&other).packages[0].files[0].clone();
    second.path = format!("Textures/{name}");
    manifest.packages[0].files.push(second);

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let sent = [sky.clone(), other.clone()];
    std::thread::spawn(move || {
        // Both are asked for, and so both parts are there, before either is answered.
        let mut asked: Vec<_> = (0..2)
            .map(|_| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                (!request.contains(&name), stream)
            })
            .collect();
        asked.sort_by_key(|(is_sky, _)| *is_sky);
        let _ = asked[0].1.write_all(&whole(&sent[1], ALL));
        let begun = Instant::now();
        while fs::read(&place).ok().as_ref() != Some(&sent[1]) && begun.elapsed().as_secs() < 30 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = asked[1].1.write_all(&whole(&sent[0], ALL));
    });

    let run = download_with_pauses(
        player.sink.clone(),
        "test",
        "127.0.0.1",
        port,
        None,
        &player.folder,
        &manifest,
        false,
        Arc::new(AtomicBool::new(false)),
        &[],
    );
    let limit = Duration::from_secs(60);
    let outcome = tokio::time::timeout(limit, run).await.expect("it ends");
    let state = load_sync_state(&player.folder, &manifest).unwrap();
    let in_place = fs::read(player.folder.join("Sky").join(&entry.path)).unwrap_or_default();
    assert!(
        !is_verified_in(&state.completed, "pkg", &entry) || in_place == sky,
        "another file counts as checked"
    );
    assert!(outcome.is_err());
}

/// The power goes during a sync: a file it had downloaded and noted has its size and its
/// time, and zeros in it. The one of an earlier sync is not hashed again, which shows in
/// that nobody notices what is done to it here.
#[tokio::test]
async fn what_a_sync_downloaded_that_was_cut_off_is_hashed_again() {
    let (first, second) = (mod_file(1, 5000), mod_file(2, 5000));
    let mut manifest = lists(&first);
    let mut entry = lists(&second).packages[0].files[0].clone();
    entry.path = "Textures/sea.dds".to_string();
    manifest.packages[0].files.push(entry.clone());
    let player = Player::new();
    let place = |name: &str| player.folder.join("Sky/Textures").join(name);
    let lose_the_end = |name: &str| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(place(name))
            .unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        file.write_all(&[0; 5000]).unwrap();
        file.set_modified(time).unwrap();
    };

    let sent = first.clone();
    let host = Host::new(move |_, from| asked_for(&sent, from, ALL));
    assert_eq!(transferred(player.sync(&host, &first, &[]).await), 5000);
    let cut_off = SharedSyncState::load(&player.folder, &manifest).unwrap();
    fs::write(place("sea.dds"), &second).unwrap();
    let look = FileLook::at(&place("sea.dds")).unwrap();
    cut_off.mark_downloaded("pkg", &entry, look).unwrap();
    cut_off.flush().unwrap();
    drop(cut_off);
    lose_the_end("sky.dds");
    lose_the_end("sea.dds");

    // The player is told how much is there, and that a sync has something to do.
    let status = instance_sync_status(&player.folder, &manifest).unwrap();
    assert_eq!((status.files_verified, status.is_complete), (2, false));
    assert!(status.can_resume);
    let counted = load_sync_state(&player.folder, &manifest)
        .unwrap()
        .completed;
    assert!(is_verified_in(
        &counted,
        "pkg",
        &manifest.packages[0].files[0]
    ));
    assert!(!is_verified_in(&counted, "pkg", &entry));

    let sent = second.clone();
    let host = Host::new(move |_, from| asked_for(&sent, from, ALL));
    let run = download_with_pauses(
        player.sink.clone(),
        "test",
        "127.0.0.1",
        host.port,
        None,
        &player.folder,
        &manifest,
        false,
        Arc::new(AtomicBool::new(false)),
        &[],
    );
    let limit = Duration::from_secs(60);
    let outcome = tokio::time::timeout(limit, run).await.expect("it ends");
    assert_eq!(transferred(outcome), 5000);
    assert_eq!(fs::read(place("sea.dds")).unwrap(), second);
    let status = instance_sync_status(&player.folder, &manifest).unwrap();
    assert!(status.is_complete);
}
