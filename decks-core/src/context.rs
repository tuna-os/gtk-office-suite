// SPDX-License-Identifier: GPL-3.0-or-later
//! Decks' adapter for the read-only local MCP presentation context (RFC-0006).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use suite_context_mcp::{ContextSource, DocumentContext};

use crate::controller::DecksController;
use crate::engine::SlideObject;

const MAX_SNAPSHOT_TEXT_BYTES: usize = 256 * 1024;

/// The runtime socket used while sharing and by `decks --mcp-relay`.
pub fn socket_path(runtime_dir: Option<OsString>) -> Option<PathBuf> {
    let dir = PathBuf::from(runtime_dir?);
    dir.is_absolute()
        .then(|| dir.join("app/org.tunaos.decks/context-mcp/context.sock"))
}

/// Resolve the system-created document-portal link before making a grant.
pub fn grant_path(path: &Path, runtime_dir: Option<OsString>) -> PathBuf {
    let portal = runtime_dir.map(|dir| PathBuf::from(dir).join("doc"));
    for prefix in portal.into_iter().chain([PathBuf::from("/home")]) {
        if let (Ok(rest), Ok(real)) = (path.strip_prefix(&prefix), std::fs::canonicalize(&prefix)) {
            return real.join(rest);
        }
    }
    path.to_path_buf()
}

/// One point-in-time view of the presentation held by the window.
#[derive(Clone, Debug)]
pub struct OpenPresentation {
    pub path: Option<PathBuf>,
    pub title: String,
    pub mime: String,
    pub revision: u64,
    pub dirty: bool,
    pub text: String,
    pub truncated: bool,
}

impl OpenPresentation {
    /// Snapshot the live model. This reads neither the presentation path nor
    /// any file content.
    pub fn from_controller(controller: &DecksController) -> OpenPresentation {
        let path = controller.file_path.borrow().as_deref().map(PathBuf::from);
        let extension = path
            .as_deref()
            .and_then(Path::extension)
            .and_then(|e| e.to_str());
        let mime = extension
            .and_then(|ext| {
                crate::FORMATS
                    .iter()
                    .find(|f| f.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
            })
            .map(|f| f.mime.to_string())
            .unwrap_or_default();
        let title = path
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into());
        let (text, truncated) = presentation_text(&controller.deck().slides);
        OpenPresentation {
            path,
            title,
            mime,
            revision: controller.revision(),
            dirty: controller.dirty.get(),
            text,
            truncated,
        }
    }

    fn into_context(self) -> DocumentContext {
        DocumentContext {
            path: self.path,
            title: self.title,
            mime: self.mime,
            revision: self.revision,
            dirty: self.dirty,
            text: self.text,
            source_truncated: self.truncated,
            ..DocumentContext::default()
        }
    }
}

/// The closure returns `None` when the presentation is no longer open or granted.
pub struct DecksContext<F: Fn() -> Option<OpenPresentation>>(pub F);

impl<F: Fn() -> Option<OpenPresentation>> ContextSource for DecksContext<F> {
    fn current(&self) -> Option<DocumentContext> {
        (self.0)().map(OpenPresentation::into_context)
    }
}

fn presentation_text(slides: &[crate::engine::Slide]) -> (String, bool) {
    let mut text = String::new();
    let mut truncated = false;
    for (index, slide) in slides.iter().enumerate() {
        let complete = append_bounded(&mut text, &format!("Slide {}:\n", index + 1))
            && append_bounded(&mut text, &format!("Slide title: {}\n", slide.title));
        if !complete {
            truncated = true;
            break;
        }
        for object in &slide.objects {
            if let SlideObject::TextBox { text: box_text, .. } = object {
                if !append_bounded(&mut text, &format!("Text box: {box_text}\n")) {
                    truncated = true;
                    break;
                }
            }
        }
        if truncated {
            break;
        }
        if !append_bounded(&mut text, &format!("Speaker notes: {}\n", slide.notes)) {
            truncated = true;
            break;
        }
    }
    (text, truncated)
}

fn append_bounded(out: &mut String, value: &str) -> bool {
    let remaining = MAX_SNAPSHOT_TEXT_BYTES.saturating_sub(out.len());
    if value.len() <= remaining {
        out.push_str(value);
        return true;
    }
    let mut cut = remaining;
    while !value.is_char_boundary(cut) {
        cut -= 1;
    }
    out.push_str(&value[..cut]);
    false
}

#[cfg(test)]
mod tests;
