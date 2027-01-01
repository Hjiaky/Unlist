// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Unlist's own window. It shows the pages with the web view of the operating system (on Windows
//! and macOS that one is not free software; see docs/adr/0002).

use std::path::{Path, PathBuf};

use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::{Icon, WindowBuilder},
};
use wry::{NewWindowResponse, PermissionResponse, WebContext, WebViewBuilder};

use crate::{
    files,
    i18n::{Lang, tr, with_lang},
    paths,
};

/// Outside links open in the browser, and `mailto:` in the mail app. Nothing else is opened.
fn open_outside(url: &str) {
    if ["https://", "http://", "mailto:"].iter().any(|start| url.starts_with(start))
        && let Err(error) = opener::open(url)
    {
        crate::log!("could not open a link: {error}");
    }
}

/// A name in the Downloads folder that is not taken yet.
fn download_path(asked: &Path) -> PathBuf {
    let name = asked.file_name().map_or("unlist-download".into(), |name| name.to_string_lossy().into_owned());
    let folder = paths::downloads();
    let (stem, ending) = name.split_once('.').map_or((name.as_str(), String::new()), |(a, b)| (a, format!(".{b}")));
    let numbered = (2..1000).map(|n| folder.join(format!("{stem}-{n}{ending}")));
    std::iter::once(folder.join(&name)).chain(numbered).find(|path| !path.exists()).unwrap_or(folder.join(&name))
}

/// There is no window to say it in, and on Windows no console either: a text file, in the program that
/// opens those.
pub fn could_not_open(error: &str) {
    let german = with_lang(Lang::De, || tr(error));
    let text = format!("Unlist lässt sich nicht öffnen: {german}\r\n\r\nUnlist cannot be opened: {error}\r\n");
    let path = std::env::temp_dir().join(format!("unlist-error-{}.txt", std::process::id()));
    if let Err(error) =
        files::write_private(&path, text.as_bytes()).and_then(|()| opener::open(&path).map_err(std::io::Error::other))
    {
        eprintln!("Unlist: {error}");
    }
}

/// Show the window until it is closed. `origin` is Unlist's own address, `first` the page to open.
pub fn show(origin: String, first: &str, data: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let events = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Unlist")
        .with_window_icon(Some(Icon::from_rgba(include_bytes!("../packaging/unlist.rgba").to_vec(), 64, 64)?))
        .with_inner_size(LogicalSize::new(1180.0, 820.0))
        .with_min_inner_size(LogicalSize::new(360.0, 480.0))
        .build(&events)?;
    let own = format!("{origin}/");
    // On Windows the web view needs a folder, and would otherwise make one next to the program.
    let mut context = WebContext::new(cfg!(windows).then(|| data.join("webview")));
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(format!("{origin}{first}"))
        .with_incognito(true) // the web view keeps no copy of a page
        .with_devtools(cfg!(debug_assertions))
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_download_started_handler(|_, path| {
            *path = download_path(path);
            true
        })
        .with_download_completed_handler(|_, path, done| {
            // Nothing in the window says where a file went, so show it in the file manager.
            if let Some(path) = path.filter(|_| done)
                && let Err(error) = opener::reveal(&path)
            {
                crate::log!("saved {}, but could not show it: {error}", path.display());
            }
        })
        .with_navigation_handler(move |url| {
            let inside = url.starts_with(&own) || url == "about:blank";
            if !inside {
                open_outside(&url);
            }
            inside
        })
        .with_new_window_req_handler(|url, _| {
            open_outside(&url);
            NewWindowResponse::Deny
        });
    #[cfg(target_os = "linux")]
    let _view = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().ok_or("the window has no room for a page")?)?
    };
    #[cfg(not(target_os = "linux"))]
    let _view = builder.build(&window).map_err(|error| {
        let missing =
            "On Windows, Unlist needs Microsoft's WebView2: https://go.microsoft.com/fwlink/p/?LinkId=2124703";
        if cfg!(windows) { format!("{error}\r\n{missing}") } else { error.to_string() }
    })?;
    events.run(move |event, _, flow| {
        let _ = (&window, &_view); // both live as long as the window
        *flow = ControlFlow::Wait;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            *flow = ControlFlow::Exit;
        }
    })
}
