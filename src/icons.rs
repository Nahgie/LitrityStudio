//! Bundle Studio's icons alongside the standard GPUI component icons.
use gpui_kit::{AssetSource, Result, SharedString, assets};
use std::borrow::Cow;

// The UI and the compiled SVG set share the same list. A new icon must be
// registered here before the UI can reference it through this module.
macro_rules! studio_icons {
    ($($name:ident),+ $(,)?) => {
        pub(crate) use gpui_kit::assets::IconName::{$($name),+};
        assets::icon_assets!(Selected, [$($name),+]);
    };
}

studio_icons!(
    ArrowDownToLine,
    ArrowRight,
    ArrowUpFromLine,
    BookOpen,
    Braces,
    BugPlay,
    Check,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    CircleDot,
    Eye,
    Pause,
    Pencil,
    Plug,
    Plus,
    Unplug,
    CodeXml,
    CornerDownRight,
    FileSearch,
    FilePlus,
    FolderPlus,
    Boxes,
    Hammer,
    Copy,
    FileText,
    Folder,
    FolderOpen,
    Languages,
    Layers,
    Lock,
    Moon,
    PanelBottom,
    PanelLeft,
    Play,
    RefreshCw,
    Save,
    Square,
    StepForward,
    Settings,
    Keyboard,
    Minus,
    Palette,
    Pilcrow,
    RotateCcw,
    Type,
    Sun,
    Terminal,
    TriangleAlert,
    Variable,
    X,
);

pub(crate) struct StudioAssets;

impl AssetSource for StudioAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Selected.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut files = assets::Assets.list(path)?;
        files.extend(Selected.list(path)?);
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_icons_are_embedded() {
        let paths = Selected.list("icons/").unwrap();
        assert!(!paths.is_empty());
        for path in paths {
            let bytes = StudioAssets.load(&path).unwrap().unwrap();
            assert!(matches!(bytes, Cow::Borrowed(_)));
            assert!(bytes.windows(4).any(|s| s == b"<svg"));
        }
    }
}
