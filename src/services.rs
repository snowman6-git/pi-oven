//! Shared server-wide application services, decoupled from per-process runtime management.

use std::sync::Arc;

use crate::{
    accounts::Accounts,
    agents_md::AgentsMd,
    auto_compact::AutoCompact,
    cache_ttl::CacheTtl,
    config::{cache_dir, Config},
    lens::Lens,
    limits::Limits,
    model_prefs::ModelPrefs,
    resume::Resume,
    retry::Long,
    update::Updates,
    usage::Usage,
};

pub struct Services {
    pub updates: Arc<Updates>,
    pub long: Arc<Long>,
    pub limits: Arc<Limits>,
    pub resume: Arc<Resume>,
    pub usage: Arc<Usage>,
    pub cache_ttl: CacheTtl,
    pub lens: Lens,
    pub prefs: Arc<ModelPrefs>,
    pub accounts: Arc<Accounts>,
    pub auto: Arc<AutoCompact>,
    pub agents_md: AgentsMd,
}

impl Services {
    pub fn open(cfg: &Config) -> Arc<Self> {
        let dir = cache_dir();
        let long = Arc::new(Long::load(cfg.retry_extension_path.as_ref()));
        let limits = Arc::new(Limits::load_file(Some(dir.join("limits.json"))));
        let resume = Arc::new(Resume::load(Some(&dir)));
        Arc::new(Self {
            updates: Default::default(),
            long,
            limits,
            resume,
            usage: Default::default(),
            cache_ttl: Default::default(),
            lens: Default::default(),
            prefs: Default::default(),
            accounts: Default::default(),
            auto: Default::default(),
            agents_md: Default::default(),
        })
    }
}
