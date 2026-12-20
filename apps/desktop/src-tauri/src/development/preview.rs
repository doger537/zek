use serde::Deserialize;
use tauri::{
    webview::{NewWindowResponse, WebviewBuilder},
    AppHandle, LogicalPosition, LogicalSize, Manager, WebviewUrl,
};

const LABEL: &str = "project-preview";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn local_url(raw: &str) -> Result<url::Url, &'static str> {
    let url = url::Url::parse(raw).map_err(|_| "INVALID_PREVIEW_URL")?;
    if raw.len() > 2048
        || url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().unwrap_or_default() == 0
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("INVALID_PREVIEW_URL");
    }
    Ok(url)
}

fn geometry(
    app: &AppHandle,
    bounds: Bounds,
) -> Result<(LogicalPosition<f64>, LogicalSize<f64>), &'static str> {
    let window = app.get_window("main").ok_or("PREVIEW_UNAVAILABLE")?;
    let scale = window.scale_factor().map_err(|_| "PREVIEW_UNAVAILABLE")?;
    let available = window
        .inner_size()
        .map_err(|_| "PREVIEW_UNAVAILABLE")?
        .to_logical::<f64>(scale);
    let x = bounds.x.max(0.0);
    let y = bounds.y.max(0.0);
    let width = (available.width - x).min(bounds.width);
    let height = (available.height - y).min(bounds.height);
    if ![x, y, width, height].into_iter().all(f64::is_finite) || width < 32.0 || height < 32.0 {
        return Err("PREVIEW_HIDDEN");
    }
    Ok((LogicalPosition::new(x, y), LogicalSize::new(width, height)))
}

#[tauri::command]
pub async fn development_preview_open(
    app: AppHandle,
    address: String,
    bounds: Bounds,
) -> Result<(), &'static str> {
    if !cfg!(windows) {
        return Err("PLATFORM_UNVERIFIED");
    }
    let url = local_url(&address)?;
    let (position, size) = geometry(&app, bounds)?;
    let origin = url.origin();
    development_preview_close(app.clone())?;
    let window = app.get_window("main").ok_or("PREVIEW_UNAVAILABLE")?;
    let child = WebviewBuilder::new(LABEL, WebviewUrl::External(url))
        .on_navigation(move |destination| destination.origin() == origin)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .disable_drag_drop_handler()
        .devtools(false)
        .incognito(true);
    window
        .add_child(child, position, size)
        .map_err(|_| "PREVIEW_UNAVAILABLE")?;
    Ok(())
}

#[tauri::command]
pub async fn development_preview_layout(
    app: AppHandle,
    bounds: Bounds,
) -> Result<(), &'static str> {
    let Some(preview) = app.get_webview(LABEL) else {
        return Ok(());
    };
    match geometry(&app, bounds) {
        Ok((position, size)) => {
            preview
                .set_position(position)
                .map_err(|_| "PREVIEW_UNAVAILABLE")?;
            preview.set_size(size).map_err(|_| "PREVIEW_UNAVAILABLE")?;
            preview.show().map_err(|_| "PREVIEW_UNAVAILABLE")?;
        }
        Err(_) => preview.hide().map_err(|_| "PREVIEW_UNAVAILABLE")?,
    }
    Ok(())
}

#[tauri::command]
pub fn development_preview_close(app: AppHandle) -> Result<(), &'static str> {
    if let Some(preview) = app.get_webview(LABEL) {
        preview.close().map_err(|_| "PREVIEW_UNAVAILABLE")?;
    }
    Ok(())
}
