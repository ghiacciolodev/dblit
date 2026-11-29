//! The built app, end to end: it opens a sample database given on the command line, draws the
//! diagram, runs a query from the editor and switches language. Everything a unit test fakes
//! is real here: the IPC permissions, the content security policy, the WebView.
//!
//! Needs, on PATH or in the environment:
//! - `tauri-driver` (`cargo install tauri-driver --locked`);
//! - the Microsoft Edge WebDriver matching the installed WebView2, as `msedgedriver.exe` on
//!   PATH or in `EDGE_DRIVER`;
//! - the app built with `just e2e-build`, which `just e2e` does first.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use fantoccini::{Client, ClientBuilder, Locator};

const DRIVER_PORT: u16 = 4444;

/// The app's log folder in this run, quoted in failure messages.
static LOGS: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
const WAIT: Duration = Duration::from_secs(20);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The driver, with the app's data and configuration in a folder of its own: the test never
/// touches the developer's saved connections, keys or history.
struct Driver {
    child: tokio::process::Child,
    _home: tempfile::TempDir,
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

async fn start() -> (Driver, Client) {
    let app = root().join("target/debug/dblit.exe");
    assert!(
        app.exists(),
        "{} is missing: run `just e2e-build`",
        app.display()
    );
    // E2E_SAMPLE opens another file, such as the English demo for the README screenshots.
    let sample = std::env::var("E2E_SAMPLE").map_or_else(
        |_| root().join("samples/shop.sqlite"),
        |name| root().join("samples").join(name),
    );
    assert!(
        sample.exists(),
        "{} is missing: run `just seed`",
        sample.display()
    );

    let home = tempfile::tempdir().expect("temp folder");
    let _ = LOGS.set(home.path().join("data").join("logs"));
    // English to start with, whatever the language of the machine: the test reads labels.
    let config = home.path().join("config");
    std::fs::create_dir_all(&config).expect("config folder");
    // E2E_THEME picks light or dark for screenshots; the smoke test keeps the system's.
    let theme = std::env::var("E2E_THEME")
        .map(|t| format!("theme = \"{t}\"\n"))
        .unwrap_or_default();
    std::fs::write(
        config.join("config.toml"),
        format!("[general]\nlanguage = \"en\"\n{theme}"),
    )
    .expect("write the configuration");

    let mut command = tokio::process::Command::new("tauri-driver");
    command
        .args(["--port", &DRIVER_PORT.to_string()])
        .env("DBLIT_DATA_DIR", home.path().join("data"))
        .env("DBLIT_CONFIG_DIR", &config)
        // Not as an argument: the Edge WebDriver puts `--` in front of every one.
        .env("DBLIT_OPEN", &sample)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(edge) = std::env::var("EDGE_DRIVER") {
        command.args(["--native-driver", &edge]);
    }
    let child = command
        .spawn()
        .expect("tauri-driver could not start: install it with `cargo install tauri-driver`");
    tokio::time::sleep(Duration::from_secs(2)).await;

    let capabilities = serde_json::json!({
        "browserName": "wry",
        "tauri:options": { "application": app }
    });
    let client = ClientBuilder::new(hyper_util::client::legacy::connect::HttpConnector::new())
        .capabilities(capabilities.as_object().expect("an object").clone())
        .connect(&format!("http://127.0.0.1:{DRIVER_PORT}"))
        .await
        .expect("no WebDriver session: is msedgedriver on PATH or in EDGE_DRIVER?");
    (Driver { child, _home: home }, client)
}

/// What the window shows, for a failure message: without it a timeout says nothing about why.
async fn page(client: &Client) -> String {
    let url = client.current_url().await.map(|u| u.to_string());
    let body = match client.find(Locator::Css("body")).await {
        Ok(body) => body.text().await.unwrap_or_default(),
        Err(e) => format!("(no body: {e})"),
    };
    let mut logs = String::new();
    if let Some(entries) = LOGS.get().and_then(|dir| std::fs::read_dir(dir).ok()) {
        for entry in entries.flatten() {
            logs.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    format!("url {url:?}, page text:\n{body}\napp log:\n{logs}")
}

async fn text_of(client: &Client, css: &str) -> String {
    match client
        .wait()
        .at_most(WAIT)
        .for_element(Locator::Css(css))
        .await
    {
        Ok(element) => element.text().await.unwrap_or_default(),
        Err(e) => panic!("no {css}: {e}\n{}", page(client).await),
    }
}

async fn button(client: &Client, label: &str) -> fantoccini::elements::Element {
    client
        .wait()
        .at_most(WAIT)
        .for_element(Locator::XPath(&format!(
            "//button[normalize-space(.)='{label}']"
        )))
        .await
        .unwrap_or_else(|e| panic!("no button {label}: {e}"))
}

#[tokio::test]
async fn the_app_opens_a_database_runs_a_query_and_speaks_italian() {
    let (_driver, client) = start().await;

    // The file from the command line is open and its tables are drawn.
    let name = text_of(&client, "header .db").await;
    assert_eq!(name, "shop.sqlite");
    let tables = client
        .wait()
        .at_most(WAIT)
        .for_element(Locator::Css("svg .table"))
        .await
        .map(|_| ());
    assert!(tables.is_ok(), "the diagram drew no table");

    // The divider before the assistant moves with the keyboard and comes back on double click.
    // Measured after the next frame, once Angular has applied the new grid.
    let width = |client: Client| async move {
        client
            .execute_async(
                "const done = arguments[arguments.length - 1];
                 requestAnimationFrame(() => requestAnimationFrame(() =>
                   done(document.querySelector('aside.assistant').getBoundingClientRect().width)));",
                vec![],
            )
            .await
            .expect("measure the assistant")
            .as_f64()
            .unwrap_or_default()
    };
    let before = width(client.clone()).await;
    let divider = client
        .find(Locator::Css("app-splitter.split-side"))
        .await
        .expect("no divider before the assistant");
    divider
        .send_keys(&char::from(fantoccini::key::Key::Left).to_string())
        .await
        .expect("move the divider");
    let wider = width(client.clone()).await;
    assert!(wider > before + 10.0, "{before} -> {wider}");
    client
        .execute(
            "document.querySelector('app-splitter.split-side')
                 .dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));",
            vec![],
        )
        .await
        .expect("double click the divider");
    let back = width(client.clone()).await;
    assert!((back - before).abs() < 1.0, "{before} -> {back}");

    // Every <style> Angular inserts for a component applies. The policy can refuse them while
    // the app still works, showing bare HTML; no unit test sees that.
    let refused = client
        .execute(
            "const applied = Array.from(document.styleSheets)
                 .filter(s => s.ownerNode?.tagName === 'STYLE').length;
             const waiting = document.querySelectorAll('link[rel=stylesheet][media=print]').length;
             return document.querySelectorAll('style').length - applied + waiting;",
            vec![],
        )
        .await
        .expect("count the styles");
    assert_eq!(
        refused,
        serde_json::json!(0),
        "styles were refused or never applied"
    );

    // A query typed in the editor runs, read-only, and its rows show.
    let editor = client
        .wait()
        .at_most(WAIT)
        .for_element(Locator::Css(".cm-content"))
        .await
        .expect("no editor");
    editor.click().await.expect("focus the editor");
    editor
        .send_keys("SELECT COUNT(*) AS n FROM clienti")
        .await
        .expect("type a query");
    button(&client, "Run").await.click().await.expect("run");
    let summary = text_of(&client, ".summary").await;
    assert!(summary.contains("1 row"), "{summary}");

    // A write is refused before it reaches the database. Ctrl+A selects the editor's text,
    // so typing replaces it.
    editor.click().await.expect("focus the editor");
    editor
        .send_keys(&format!("{}a", char::from(fantoccini::key::Key::Control)))
        .await
        .expect("select all");
    editor
        .send_keys("DELETE FROM clienti")
        .await
        .expect("type a write");
    button(&client, "Run").await.click().await.expect("run");
    let refused = text_of(&client, ".note.error").await;
    assert!(refused.contains("Not run"), "{refused}");

    // Italian: the page reloads in the other build, and the database is still open.
    // Italian, from the View menu of the menu bar.
    client
        .wait()
        .at_most(WAIT)
        .for_element(Locator::XPath(
            "//*[@role='menubar']//button[normalize-space(.)='View']",
        ))
        .await
        .expect("no View menu")
        .click()
        .await
        .expect("open the View menu");
    client
        .wait()
        .at_most(WAIT)
        .for_element(Locator::XPath(
            "//button[@role='menuitemradio'][.//span[normalize-space(.)='Italiano']]",
        ))
        .await
        .expect("no Italian in the menu")
        .click()
        .await
        .expect("choose Italian");
    let run = button(&client, "Esegui").await;
    assert!(run.is_displayed().await.unwrap_or(false));
    assert_eq!(text_of(&client, "header .db").await, "shop.sqlite");

    // The backend writes in English; the reason for the refusal shows in Italian anyway.
    let editor = client
        .wait()
        .at_most(WAIT)
        .for_element(Locator::Css(".cm-content"))
        .await
        .expect("no editor after the reload");
    editor.click().await.expect("focus the editor");
    editor
        .send_keys(&format!("{}a", char::from(fantoccini::key::Key::Control)))
        .await
        .expect("select all");
    editor
        .send_keys("DELETE FROM clienti")
        .await
        .expect("type a write");
    run.click().await.expect("run");
    let refused = text_of(&client, ".note.error").await;
    assert!(refused.contains("Non eseguita"), "{refused}");
    assert!(refused.contains("solo query che leggono dati"), "{refused}");

    client.close().await.expect("close the session");
}

/// Saves what the window shows as a PNG: for checking the look of a build without a person at
/// the screen, and for the README. `E2E_SCREENSHOT` is the file; `E2E_QUERY` is typed, formatted
/// and run first, and `E2E_CHART=1` then shows the chart. The window is 1440 by 900.
#[tokio::test]
#[ignore = "writes a picture; run with --ignored"]
async fn screenshot() {
    let out = std::env::var("E2E_SCREENSHOT").expect("set E2E_SCREENSHOT to a .png path");
    let (_driver, client) = start().await;
    client
        .set_window_size(1440, 900)
        .await
        .expect("size the window");
    text_of(&client, "header .db").await;
    if let Ok(query) = std::env::var("E2E_QUERY") {
        let editor = client
            .wait()
            .at_most(WAIT)
            .for_element(Locator::Css(".cm-content"))
            .await
            .expect("no editor");
        editor.click().await.expect("focus the editor");
        editor.send_keys(&query).await.expect("type the query");
        // Completion may still be open after the last word; Escape closes it.
        editor
            .send_keys(&char::from(fantoccini::key::Key::Escape).to_string())
            .await
            .expect("close completion");
        button(&client, "Format")
            .await
            .click()
            .await
            .expect("format");
        tokio::time::sleep(Duration::from_millis(500)).await;
        button(&client, "Run").await.click().await.expect("run");
        text_of(&client, ".summary").await;
        if std::env::var("E2E_CHART").is_ok_and(|v| v == "1") {
            client
                .find(Locator::Css("button[title='Chart']"))
                .await
                .expect("no chart toggle")
                .click()
                .await
                .expect("show the chart");
        }
    }
    // The diagram lays itself out after the schema arrives, and refits after the resize.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let png = client.screenshot().await.expect("take the screenshot");
    std::fs::write(&out, png).expect("write the screenshot");
    client.close().await.expect("close the session");
}
