//! Rendering of the first page of a document that the user is about to send.
//!
//! Rendering runs a complex parser, and a file to send may come from someone
//! else. So `suite-convert` runs in a Flatpak sandbox of its own, without
//! network, which gets the document on stdin and writes a PNG image to stdout.

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use futures_util::future::try_join;
use mime::Mime;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    task::JoinSet,
};
use tracing::debug;

use crate::RUNTIME;

/// The file that only exists inside a Flatpak sandbox.
const FLATPAK_INFO: &str = "/.flatpak-info";
/// The program that starts a command in another sandbox.
const FLATPAK_SPAWN: &str = "flatpak-spawn";
/// The path of the renderer in our Flatpak.
const RENDERER: &str = "/app/bin/suite-convert";
/// The width of the rendered page, in pixels.
///
/// This is enough for the largest thumbnail that we generate from it.
const PAGE_WIDTH: &str = "800";
/// The signature at the start of a PNG image.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The limits of a run of the renderer.
#[derive(Debug, Clone, Copy)]
struct RenderLimits {
    /// The largest document that is rendered.
    max_input_bytes: u64,
    /// The largest image that is accepted.
    max_output_bytes: u64,
    /// How long the renderer can run.
    timeout: Duration,
}

/// The limits of a run of the renderer.
const RENDER_LIMITS: RenderLimits = RenderLimits {
    // 20 MiB.
    max_input_bytes: 20 * 1024 * 1024,
    // 8 MiB.
    max_output_bytes: 8 * 1024 * 1024,
    timeout: Duration::from_secs(10),
};

/// The `--from` value of the renderer for the given MIME type.
///
/// Returns `None` if documents of this type are not rendered.
fn render_format(mime: &Mime) -> Option<&'static str> {
    Some(match mime.essence_str() {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/vnd.oasis.opendocument.text" => "odt",
        "application/vnd.oasis.opendocument.spreadsheet" => "ods",
        "application/vnd.oasis.opendocument.presentation" => "odp",
        _ => return None,
    })
}

/// The arguments of `flatpak-spawn` to render a document of the given format.
///
/// They must not contain the name or any content of the file.
fn renderer_args(format: &str) -> Vec<String> {
    [
        "--sandbox",
        "--no-network",
        // Kill the renderer if `flatpak-spawn` is killed.
        "--watch-bus",
        RENDERER,
        "--from",
        format,
        "--to",
        "png",
        "--page",
        "1",
        "--size",
        PAGE_WIDTH,
        // Read from stdin and write to stdout.
        "-",
        "-",
    ]
    .map(ToOwned::to_owned)
    .into()
}

/// Render the first page of the document at the given path as a PNG image.
///
/// This must only be used for a file that the user is about to send, never for
/// a document that was received, and not for an encrypted document.
///
/// Returns `None` if this kind of document is not rendered, if we are not
/// inside Flatpak, or if the rendering failed. Dropping the future kills the
/// renderer.
pub(crate) async fn render_first_page(path: PathBuf, mime: &Mime) -> Option<Vec<u8>> {
    let format = render_format(mime)?;

    // Never run the renderer without a sandbox.
    if !Path::new(FLATPAK_INFO).exists() {
        return None;
    }

    run_renderer(
        FLATPAK_SPAWN.to_owned(),
        renderer_args(format),
        path,
        RENDER_LIMITS,
    )
    .await
}

/// Run the given command, with the file at the given path as its input, and
/// return the PNG image that it writes.
async fn run_renderer(
    program: String,
    args: Vec<String>,
    path: PathBuf,
    limits: RenderLimits,
) -> Option<Vec<u8>> {
    // The tasks of a `JoinSet` are aborted when it is dropped.
    let mut tasks = JoinSet::new();
    tasks.spawn_on(
        async move {
            let input =
                tokio::task::spawn_blocking(move || read_input(&path, limits.max_input_bytes))
                    .await
                    .map_err(io::Error::other)??;
            let mut child = Command::new(program)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;

            let result = tokio::time::timeout(
                limits.timeout,
                communicate(&mut child, input, limits.max_output_bytes),
            )
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));

            if result.is_err() {
                // The process might have exited already.
                let _ = child.kill().await;
            }

            result
        },
        RUNTIME.handle(),
    );

    tasks
        .join_next()
        .await?
        .map_err(io::Error::other)
        .flatten()
        // The error does not contain the name or the content of the file.
        .inspect_err(|error| debug!("Could not render preview of document: {error}"))
        .ok()
}

/// Read the file at the given path, if it is not larger than the limit.
fn read_input(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let mut input = Vec::new();
    File::open(path)?
        .take(max_bytes + 1)
        .read_to_end(&mut input)?;

    if input.len() as u64 > max_bytes {
        return Err(io::Error::other("the document is too large"));
    }

    Ok(input)
}

/// Write the input to the process and read the PNG image from it.
async fn communicate(
    child: &mut Child,
    input: Vec<u8>,
    max_output_bytes: u64,
) -> io::Result<Vec<u8>> {
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(io::Error::other("the process has no pipes"));
    };

    // Write and read at the same time, otherwise both processes can wait for each
    // other when a pipe is full.
    let write = async move {
        // The process does not have to read everything, its exit status tells
        // whether it succeeded. Dropping `stdin` closes the pipe.
        let _ = stdin.write_all(&input).await;
        Ok(())
    };
    let read = async move {
        let mut output = Vec::new();
        stdout
            .take(max_output_bytes + 1)
            .read_to_end(&mut output)
            .await?;

        if output.len() as u64 > max_output_bytes {
            return Err(io::Error::other("the image is too large"));
        }

        Ok(output)
    };
    let ((), output) = try_join(write, read).await?;

    let status = child.wait().await?;
    if !status.success() {
        return Err(io::Error::other(format!("the renderer failed: {status}")));
    }
    if !output.starts_with(PNG_SIGNATURE) {
        return Err(io::Error::other("the output is not a PNG image"));
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use std::{io::Write, time::Instant};

    use super::*;
    use crate::RUNTIME;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

    fn input(content: &[u8]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(content).unwrap();
        file
    }

    /// Run a shell script in place of `flatpak-spawn`.
    fn run(script: &str, content: &[u8], limits: RenderLimits) -> Option<Vec<u8>> {
        let file = input(content);
        RUNTIME.block_on(run_renderer(
            "sh".to_owned(),
            vec!["-c".to_owned(), script.to_owned()],
            file.path().to_owned(),
            limits,
        ))
    }

    #[test]
    fn formats_that_are_rendered() {
        for (mime, format) in [
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "docx",
            ),
            (
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "xlsx",
            ),
            (
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                "pptx",
            ),
            ("application/vnd.oasis.opendocument.text", "odt"),
            ("application/vnd.oasis.opendocument.spreadsheet", "ods"),
            ("application/vnd.oasis.opendocument.presentation", "odp"),
        ] {
            assert_eq!(
                render_format(&mime.parse().unwrap()),
                Some(format),
                "{mime}"
            );
        }

        for mime in [
            "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
            "application/vnd.openxmlformats-officedocument.presentationml.template",
            "application/vnd.oasis.opendocument.text-template",
            "application/vnd.oasis.opendocument.spreadsheet-template",
            "application/vnd.oasis.opendocument.presentation-template",
            "application/pdf",
            "application/msword",
            "text/plain",
            "image/png",
        ] {
            assert_eq!(render_format(&mime.parse().unwrap()), None, "{mime}");
        }
    }

    #[test]
    fn arguments_of_the_sandboxed_renderer() {
        assert_eq!(
            renderer_args("docx"),
            [
                "--sandbox",
                "--no-network",
                "--watch-bus",
                "/app/bin/suite-convert",
                "--from",
                "docx",
                "--to",
                "png",
                "--page",
                "1",
                "--size",
                "800",
                "-",
                "-",
            ]
        );
    }

    #[test]
    fn document_goes_through_the_pipes() {
        // Larger than the buffer of a pipe, so writing and reading must happen
        // at the same time.
        let mut content = PNG.to_vec();
        content.resize(4 * 1024 * 1024, 1);

        assert_eq!(run("cat", &content, RENDER_LIMITS), Some(content.clone()));
    }

    #[test]
    fn input_cap() {
        let limits = RenderLimits {
            max_input_bytes: PNG.len() as u64,
            ..RENDER_LIMITS
        };

        assert_eq!(run("cat", PNG, limits).as_deref(), Some(PNG));

        let mut content = PNG.to_vec();
        content.push(0);
        assert_eq!(run("cat", &content, limits), None);
    }

    #[test]
    fn output_cap() {
        let limits = RenderLimits {
            max_output_bytes: PNG.len() as u64,
            ..RENDER_LIMITS
        };

        assert_eq!(run("cat", PNG, limits).as_deref(), Some(PNG));

        // Output that never ends.
        let started = Instant::now();
        assert_eq!(run("cat; exec cat /dev/zero", PNG, limits), None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn timeout() {
        let limits = RenderLimits {
            timeout: Duration::from_millis(200),
            ..RENDER_LIMITS
        };

        let started = Instant::now();
        assert_eq!(run("cat; exec sleep 30", PNG, limits), None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn non_zero_exit() {
        assert_eq!(run("cat; exit 2", PNG, RENDER_LIMITS), None);
    }

    #[test]
    fn output_that_is_not_png() {
        assert_eq!(run("echo no", PNG, RENDER_LIMITS), None);
        assert_eq!(run("true", PNG, RENDER_LIMITS), None);
    }

    #[test]
    fn renderer_that_does_not_read_its_input() {
        let mut content = PNG.to_vec();
        content.resize(4 * 1024 * 1024, 1);
        let script = r"printf '\211PNG\r\n\032\n'";

        assert_eq!(
            run(script, &content, RENDER_LIMITS).as_deref(),
            Some(&PNG[..8])
        );
    }

    #[test]
    fn missing_program() {
        let file = input(PNG);
        let result = RUNTIME.block_on(run_renderer(
            "/nonexistent/flatpak-spawn".to_owned(),
            Vec::new(),
            file.path().to_owned(),
            RENDER_LIMITS,
        ));

        assert_eq!(result, None);
    }

    #[test]
    fn dropping_the_future_kills_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let file = input(PNG);

        RUNTIME.block_on(async {
            let run = run_renderer(
                "sh".to_owned(),
                vec!["-c".to_owned(), script],
                file.path().to_owned(),
                RENDER_LIMITS,
            );
            // Cancel once the process runs.
            let cancel = async {
                while std::fs::read_to_string(&pid_file).map_or(true, |pid| !pid.ends_with('\n')) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            futures_util::future::select(Box::pin(run), Box::pin(cancel)).await;
        });

        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let stat = format!("/proc/{}/stat", pid.trim());
        // The process is gone, or waits to be reaped.
        let is_dead = || std::fs::read_to_string(&stat).map_or(true, |stat| stat.contains(") Z "));
        let started = Instant::now();
        while !is_dead() {
            assert!(started.elapsed() < Duration::from_secs(5), "still running");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn tokio_features_are_not_only_for_tests() {
        // `cargo test` and `clippy --all-targets` also enable the features of the
        // dev-dependencies, so they cannot tell when the app does not build.
        let manifest = include_str!("../../../Cargo.toml");
        let (dependencies, _) = manifest.split_once("[dev-dependencies]").unwrap();
        let tokio = dependencies
            .lines()
            .find(|line| line.starts_with("tokio = "))
            .unwrap();

        for feature in ["io-util", "process", "rt", "time"] {
            assert!(tokio.contains(&format!("\"{feature}\"")), "{feature}");
        }
    }

    #[test]
    fn manifests_ship_the_renderer_without_new_permissions() {
        const PERMISSIONS: [&str; 9] = [
            "--socket=fallback-x11",
            "--socket=wayland",
            "--socket=pulseaudio",
            "--share=network",
            "--share=ipc",
            "--device=dri",
            // Added for Send by Mail (#3287), not for the document renderer.
            "--talk-name=org.tunaos.lifafa",
            // Push settings (#3175), see docs/SANDBOX-AUDIT.md.
            "--talk-name=org.unifiedpush.Distributor.*",
            // Added for "Use My Online Account" (#2775).
            "--talk-name=org.tunaos.portal.Accounts",
        ];
        const DEVEL_ENV: [&str; 3] = [
            "--env=RUST_LOG=fractal=debug,warn",
            "--env=G_MESSAGES_DEBUG=none",
            "--env=RUST_BACKTRACE=1",
        ];

        for (manifest, extra) in [
            (include_str!("../../../org.tunaos.mandelbrot.json"), &[][..]),
            (
                include_str!("../../../build-aux/org.tunaos.mandelbrot.Devel.json"),
                &DEVEL_ENV[..],
            ),
        ] {
            let manifest: serde_json::Value = serde_json::from_str(manifest).unwrap();

            let finish_args = manifest["finish-args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(finish_args, [&PERMISSIONS[..], extra].concat());

            let modules = manifest["modules"].as_array().unwrap();
            let position = |name: &str| modules.iter().position(|m| m["name"] == name);
            let renderer = position("suite-convert").expect("no suite-convert module");
            assert!(renderer < position("fractal").unwrap());

            let commands = modules[renderer]["build-commands"].to_string();
            assert!(commands.contains("cargo build --locked --release -p suite-convert"));
            assert!(commands.contains("/app/bin/suite-convert"));
            assert!(!commands.contains("thumbnailer"));
        }
    }
}
