//! SFTP against OpenSSH's internal-sftp subsystem, including permissions,
//! large files, cancellation cleanup and private-directory mutations.

use anyhow::Result;
use std::path::Path;
use termicrab::ssh::sftp::SftpClient;
use tokio_util::sync::CancellationToken;

use crate::common::{Lab, TempDir};

async fn sftp(lab: &Lab, user: &str) -> Result<SftpClient> {
    let session = lab.connect(user, lab.pubkey_auth()).await?;
    SftpClient::open(session.handle.clone()).await
}

#[tokio::test]
#[ignore]
async fn lists_seeded_files() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let client = sftp(&lab, "sftpuser").await?;
    let names: Vec<String> = client
        .list_dir("/home/sftpuser")
        .await?
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(names.iter().any(|name| name == "hello.txt"));
    assert!(names.iter().any(|name| name == "large-8mb.bin"));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn reads_eight_megabyte_file_in_ranges() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let client = sftp(&lab, "sftpuser").await?;
    let ranges: Vec<(u64, usize)> = (0..4)
        .map(|index| (index * 2 * 1024 * 1024, 2 * 1024 * 1024))
        .collect();
    let chunks = client
        .read_ranges_parallel("large-8mb.bin", &ranges, 4)
        .await?;
    let bytes: Vec<u8> = chunks.concat();
    assert_eq!(bytes.len(), 8 * 1024 * 1024);
    assert!(bytes.iter().all(|byte| *byte == b'B'));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn private_directory_roundtrip() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-sftp");
    let client = sftp(&lab, "sftpuser").await?;
    let dir = format!("roundtrip-{}", uuid::Uuid::new_v4());
    client.create_dir(&dir).await?;

    let local = temp.path().join("upload.bin");
    let data: Vec<u8> = (0..256 * 1024).map(|index| (index % 251) as u8).collect();
    std::fs::write(&local, &data)?;
    let source = format!("{dir}/uploaded.bin");
    client
        .upload(&local, &source, |_| {}, CancellationToken::new())
        .await?;
    assert_eq!(client.metadata(&source).await?.len as usize, data.len());

    let target = format!("{dir}/renamed.bin");
    client.rename(&source, &target).await?;
    assert!(client.metadata(&source).await.is_err());
    assert!(client
        .list_dir(&dir)
        .await?
        .iter()
        .any(|entry| entry.name == "renamed.bin"));

    let downloaded = temp.path().join("downloaded.bin");
    client
        .download(&target, &downloaded, |_| {}, CancellationToken::new())
        .await?;
    assert_eq!(std::fs::read(&downloaded)?, data);

    client.remove_file(&target).await?;
    client.remove_dir(&dir).await?;
    assert!(client.metadata(&dir).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn permission_denied_outside_the_sftp_home() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-denied");
    let client = sftp(&lab, "sftpuser").await?;

    let local = temp.path().join("denied.bin");
    std::fs::write(&local, b"must not be written")?;
    assert!(
        client
            .upload(&local, "/srv/readonly/denied.bin", |_| {}, CancellationToken::new())
            .await
            .is_err(),
        "a read-only directory must reject uploads"
    );
    assert!(
        client
            .download("/root/secret.txt", &temp.path().join("secret.txt"), |_| {}, CancellationToken::new())
            .await
            .is_err(),
        "root-only files must not be readable by sftpuser"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cancelled_upload_leaves_no_remote_target() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-cancel-upload");
    let client = sftp(&lab, "sftpuser").await?;
    let local = temp.path().join("source.bin");
    std::fs::write(&local, vec![b'z'; 1024 * 1024])?;
    let remote = format!("cancel-upload-{}.bin", uuid::Uuid::new_v4());

    let token = CancellationToken::new();
    token.cancel();
    assert!(client
        .upload(&local, &remote, |_| {}, token)
        .await
        .is_err());
    assert!(client.metadata(&remote).await.is_err());
    assert!(
        client
            .metadata(&format!("{remote}.termicrab-partial"))
            .await
            .is_err(),
        "the staging file must be removed after cancellation"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cancelled_download_leaves_no_local_partial() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-cancel-download");
    let client = sftp(&lab, "sftpuser").await?;
    let local = temp.path().join("source.bin");
    std::fs::write(&local, vec![b'q'; 1024 * 1024])?;
    let remote = format!("cancel-download-{}.bin", uuid::Uuid::new_v4());
    client
        .upload(&local, &remote, |_| {}, CancellationToken::new())
        .await?;

    let target = temp.path().join("target.bin");
    let token = CancellationToken::new();
    token.cancel();
    assert!(client
        .download(&remote, &target, |_| {}, token)
        .await
        .is_err());
    assert!(!target.exists());
    assert!(!Path::new(&format!(
        "{}/target.termicrab-partial",
        temp.path().display()
    ))
    .exists());
    Ok(())
}

/// The UI opens the browser on the relative path `"."`, which the server
/// resolves to the login directory. The absolute-path test above would not
/// catch it if only `"."` were broken.
#[tokio::test]
#[ignore]
async fn lists_the_login_directory_by_relative_path() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let client = sftp(&lab, "sftpuser").await?;
    let names: Vec<String> = client
        .list_dir(".")
        .await?
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(
        names.len() >= 8,
        "expected the seeded login directory, got {names:?}"
    );
    assert!(names.iter().any(|name| name == "hello.txt"));
    assert!(names.iter().any(|name| name == "nested"));
    Ok(())
}

/// Renders the real browser against the lab. This distinguishes "the listing
/// never arrived" from "the listing arrived but no row was painted" -- the two
/// look identical in a blank pane.
#[tokio::test]
#[ignore]
async fn sftp_view_paints_the_login_directory() -> Result<()> {
    use gpui_kit::gpui::{
        AppContext as _, Bounds, TestAppContext, VisualTestContext, WindowBounds, WindowOptions,
        point, px, size,
    };
    use std::time::Duration;
    use termicrab::ui::sftp_view::SftpView;

    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let client = sftp(&lab, "sftpuser").await?;

    let _ = env_logger::builder()
        .is_test(true)
        .filter_level(log::LevelFilter::Debug)
        .try_init();
    let cx = TestAppContext::single();
    cx.update(gpui_kit::component::init);
    let (window, _view) = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(900.), px(600.)),
            ))),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| SftpView::new(client, ".".to_string(), false, window, cx))
        })
        .expect("open test window")
    });
    let cx = VisualTestContext::from_window(window, &cx).into_mut();

    let mut first_row = None;
    for _ in 0..100 {
        cx.run_until_parked();
        first_row = cx.debug_bounds("#sftp-entry-0");
        if first_row.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let view = cx.debug_bounds("#sftp-view").expect("view bounds");
    let list = cx.debug_bounds("#sftp-list").expect("list container bounds");
    let empty_note = cx.debug_bounds("#sftp-empty-note");
    println!(
        "view={:?} list={:?} empty_note={:?} first_row={:?}",
        view.size,
        list.size,
        empty_note.map(|bounds| bounds.size),
        first_row.map(|bounds| bounds.size)
    );

    let first_row = first_row.expect("the first entry must be painted");
    assert!(
        f32::from(first_row.size.height) > 0.,
        "the first entry was painted with no height"
    );
    let last_row = cx
        .debug_bounds("#sftp-entry-7")
        .expect("all eight entries must be painted");
    assert!(f32::from(last_row.size.height) > 0.);
    Ok(())
}

/// The tree must line its columns up with the header, nest directory children
/// under their parent, and preview a file in a dialog rather than a new tab.
#[tokio::test]
#[ignore]
async fn sftp_tree_aligns_columns_nests_directories_and_previews_files() -> Result<()> {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::gpui::{
        AppContext as _, Bounds, Modifiers, Pixels, TestAppContext,
        VisualTestContext, WindowBounds, WindowOptions, point, px, size,
    };
    use termicrab::ui::sftp_view::SftpView;

    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let client = sftp(&lab, "sftpuser").await?;

    let cx = TestAppContext::single();
    cx.update(gpui_kit::component::init);
    let (window, _view) = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(900.), px(600.)),
            ))),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| SftpView::new(client, ".".to_string(), false, window, cx))
        })
        .expect("open test window")
    });
    let mut cx = VisualTestContext::from_window(window, &cx);

    async fn wait_for(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> Option<Bounds<Pixels>> {
        use std::time::Duration;
        let mut found = None;
        for _ in 0..100 {
            cx.run_until_parked();
            found = cx.debug_bounds(selector);
            if found.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        found
    }

    let first_row = wait_for(&mut cx, "#sftp-entry-0")
        .await
        .expect("the first entry must be painted");
    let second_row = cx.debug_bounds("#sftp-entry-1").expect("second entry");
    assert!(
        f32::from(first_row.size.width) > 700.,
        "a row must span the pane, got {:?}",
        first_row.size
    );
    assert!(
        (f32::from(first_row.size.width) - f32::from(second_row.size.width)).abs() < 0.5,
        "rows must share one width"
    );

    let header_size = cx.debug_bounds("#sftp-header-size").expect("header size cell");
    let row_size = cx.debug_bounds("#sftp-size-0").expect("row size cell");
    assert!(
        (f32::from(header_size.origin.x) - f32::from(row_size.origin.x)).abs() < 1.,
        "the size column must start where the header says: header={:?} row={:?}",
        header_size,
        row_size
    );
    assert!(
        (f32::from(header_size.size.width) - f32::from(row_size.size.width)).abs() < 1.,
        "the size column must be as wide as the header cell"
    );

    fn row_count(cx: &mut VisualTestContext) -> usize {
        (0..)
            .take_while(|ix| cx.debug_bounds(table_row(*ix)).is_some())
            .count()
    }
    fn table_row(ix: usize) -> &'static str {
        row_selectors()[ix]
    }
    fn row_selectors() -> &'static [&'static str] {
        ROW_SELECTORS
    }
    const ROW_SELECTORS: &[&str] = &[
        "#sftp-entry-0", "#sftp-entry-1", "#sftp-entry-2", "#sftp-entry-3",
        "#sftp-entry-4", "#sftp-entry-5", "#sftp-entry-6", "#sftp-entry-7",
        "#sftp-entry-8", "#sftp-entry-9", "#sftp-entry-10", "#sftp-entry-11",
        "#sftp-entry-12", "#sftp-entry-13", "#sftp-entry-14", "#sftp-entry-15",
    ];

    let collapsed_rows = row_count(&mut cx);
    assert!(
        collapsed_rows >= 8,
        "the login directory must list its seeded entries, got {collapsed_rows}"
    );

    let directory = cx.debug_bounds("#sftp-toggle-0").expect("first row is a directory");
    cx.simulate_click(
        directory.origin + (directory.size / 2.).into(),
        Modifiers::default(),
    );
    let mut expanded_rows = collapsed_rows;
    for _ in 0..100 {
        cx.run_until_parked();
        expanded_rows = row_count(&mut cx);
        if expanded_rows > collapsed_rows {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        expanded_rows > collapsed_rows,
        "expanding the first directory must add its child row ({collapsed_rows} before)"
    );

    let directory = cx.debug_bounds("#sftp-toggle-0").expect("first row is a directory");
    cx.simulate_click(
        directory.origin + (directory.size / 2.).into(),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert_eq!(
        row_count(&mut cx),
        collapsed_rows,
        "collapsing the directory must hide its child row again"
    );

    let preview = wait_for(&mut cx, "#sftp-preview-1")
        .await
        .expect("a file row must offer a preview button");
    cx.simulate_click(
        preview.origin + (preview.size / 2.).into(),
        Modifiers::default(),
    );
    assert!(
        cx.update(|window, cx| window.has_active_dialog(cx)),
        "previewing a file must open a dialog"
    );
    let editor = wait_for(&mut cx, "#editor-view")
        .await
        .expect("the preview dialog must paint the editor");
    assert!(
        f32::from(editor.size.height) > 0.,
        "the previewed editor must have height"
    );
    Ok(())
}
