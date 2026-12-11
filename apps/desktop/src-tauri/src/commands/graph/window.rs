use oah_core::app::graph::GraphProject;
use serde::{Deserialize, Serialize};
use tauri::{Manager, Runtime, Url, WebviewWindow};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Wiki,
    Database,
}

impl Kind {
    pub(super) const ALL: [Self; 2] = [Self::Wiki, Self::Database];

    pub(crate) fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.label() == label)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Wiki => "wiki-graph",
            Self::Database => "database-graph",
        }
    }

    pub(crate) fn route(self) -> &'static str {
        match self {
            Self::Wiki => "wiki",
            Self::Database => "database",
        }
    }

    pub(super) fn title(self, locale: Locale, project: Option<&GraphProject>) -> String {
        let base = match (self, locale) {
            (Self::Wiki, Locale::Ko) => "위키 관계 그래프",
            (Self::Wiki, Locale::En) => "Wiki connections",
            (Self::Database, Locale::Ko) => "데이터베이스 연결 지도",
            (Self::Database, Locale::En) => "Database connections",
        };
        match project
            .map(GraphProject::name)
            .filter(|name| !name.is_empty())
        {
            Some(name) => format!("{base} — {name}"),
            None => base.into(),
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Locale {
    Ko,
    En,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    Light,
    Dark,
    System,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphOpenReq {
    pub(super) kind: Kind,
    pub(super) locale: Locale,
    theme: Theme,
}

impl GraphOpenReq {
    pub(super) fn app_path(&self) -> String {
        let locale = match self.locale {
            Locale::Ko => "ko",
            Locale::En => "en",
        };
        let theme = match self.theme {
            Theme::Light => "light",
            Theme::Dark => "dark",
            Theme::System => "system",
        };
        format!(
            "index.html?graph={}&locale={locale}&theme={theme}",
            self.kind.route()
        )
    }

    pub(super) fn follow_url<R: Runtime>(&self, window: &WebviewWindow<R>) -> tauri::Result<Url> {
        let url = window
            .url()?
            .join(&self.app_path())
            .map_err(tauri::Error::InvalidUrl)?;
        let dev_url = window
            .app_handle()
            .config()
            .build
            .dev_url
            .as_ref()
            .filter(|_| tauri::is_dev());
        if crate::install_links::is_graph_url(&url, self.kind, dev_url, cfg!(windows)) {
            Ok(url)
        } else {
            Err(tauri::Error::InvalidWebviewUrl(
                "graph navigation requires a local app URL",
            ))
        }
    }
}

pub(super) fn focus<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    if window.is_minimized()? {
        window.unminimize()?;
    }
    window.show()?;
    window.set_focus()
}
