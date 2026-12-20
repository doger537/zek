//! Local-only provider settings and explicitly initiated text requests.
mod completion;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

pub use las_domain::ai::{Answer, Budget, Meter, Offer, Usage};
use las_storage::{ai::LedgerError, SqliteRoomRepository};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    InvalidEndpoint,
    InvalidModel,
    InvalidKey,
    InvalidPrompt,
    InvalidOutputLimit,
    KeyringUnavailable,
    NotConfigured,
    Busy,
    Network,
    Timeout,
    Authentication,
    RateLimit,
    RequestRejected,
    ProviderUnavailable,
    InvalidResponse,
    ResponseTooLarge,
    NoText,
    InvalidBudget,
    BudgetExceeded,
    LedgerUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    OpenAi,
    Compatible,
    Anthropic,
    Gemini,
    DeepSeek,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub provider: Provider,
    pub base_url: String,
    pub model: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub profile: Profile,
    // Intentionally no Debug implementation or IPC response containing this type.
    pub api_key: Option<String>,
    #[serde(default)]
    pub budget: Option<Budget>,
    #[serde(default)]
    pub id: Option<Uuid>,
}

impl Drop for Configuration {
    fn drop(&mut self) {
        if let Some(key) = self.api_key.as_mut() {
            key.zeroize();
        }
    }
}

const SERVICE: &str = "local-ai-studio-ai";
const OPENAI_BASE: &str = "https://api.openai.com/v1";

#[derive(Serialize)]
pub struct Settings {
    pub profile: Profile,
    pub budget: Option<Budget>,
    pub meter: Meter,
}

impl Configuration {
    fn validate(&mut self) -> Result<Url> {
        let base = match self.profile.provider {
            Provider::OpenAi => OPENAI_BASE,
            Provider::Compatible => self.profile.base_url.trim(),
            Provider::Anthropic => "https://api.anthropic.com/v1",
            Provider::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Provider::DeepSeek => "https://api.deepseek.com/v1",
        };
        if base.len() > 512 {
            return Err(Error::InvalidEndpoint);
        }
        let endpoint = Url::parse(base).map_err(|_| Error::InvalidEndpoint)?;
        let loopback = match endpoint.host() {
            Some(url::Host::Ipv4(addr)) => addr.is_loopback(),
            Some(url::Host::Ipv6(addr)) => addr.is_loopback(),
            _ => false,
        };
        if endpoint.host().is_none()
            || !(endpoint.scheme() == "https" || endpoint.scheme() == "http" && loopback)
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(Error::InvalidEndpoint);
        }
        self.profile.base_url = endpoint.as_str().trim_end_matches('/').to_owned();
        if self.profile.base_url.len() > 512 {
            return Err(Error::InvalidEndpoint);
        }
        self.profile.model = self.profile.model.trim().to_owned();
        if self.profile.model.is_empty()
            || self.profile.model.len() > 160
            || self.profile.model.chars().any(char::is_control)
        {
            return Err(Error::InvalidModel);
        }
        if self.profile.provider == Provider::Gemini
            && !self
                .profile
                .model
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
        {
            return Err(Error::InvalidModel);
        }
        if self.budget.is_some_and(|budget| !budget.valid()) {
            return Err(Error::InvalidBudget);
        }
        match &self.api_key {
            Some(key)
                if !key.is_empty()
                    && key.len() <= 512
                    && key.bytes().all(|b| b.is_ascii_graphic()) => {}
            None if loopback => {}
            _ => return Err(Error::InvalidKey),
        }
        let mut endpoint =
            Url::parse(&self.profile.base_url).map_err(|_| Error::InvalidEndpoint)?;
        let mut segments = endpoint
            .path_segments_mut()
            .map_err(|_| Error::InvalidEndpoint)?;
        segments.pop_if_empty();
        match self.profile.provider {
            Provider::Anthropic => {
                segments.push("messages");
            }
            Provider::Gemini => {
                segments.extend(["models", &format!("{}:generateContent", self.profile.model)]);
            }
            _ => {
                segments.extend(["chat", "completions"]);
            }
        }
        drop(segments);
        Ok(endpoint)
    }
}

/// One profile per OS account. The desktop scopes the test profile separately.
pub struct Gateway {
    account: String,
    request: Mutex<()>,
}

impl Gateway {
    pub fn new(account: String) -> Self {
        Self {
            account,
            request: Mutex::new(()),
        }
    }

    async fn with_store<T: Send + 'static>(
        &self,
        operation: impl FnOnce(keyring::Entry) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let account = self.account.clone();
        tokio::task::spawn_blocking(move || {
            let entry =
                keyring::Entry::new(SERVICE, &account).map_err(|_| Error::KeyringUnavailable)?;
            operation(entry)
        })
        .await
        .map_err(|_| Error::KeyringUnavailable)?
    }

    async fn stored(&self) -> Result<Option<Configuration>> {
        self.with_store(|entry| {
            let password = match entry.get_password() {
                Ok(password) => Zeroizing::new(password),
                Err(keyring::Error::NoEntry) => return Ok(None),
                Err(_) => return Err(Error::KeyringUnavailable),
            };
            let mut settings: Configuration =
                serde_json::from_str(&password).map_err(|_| Error::KeyringUnavailable)?;
            settings.validate()?;
            Ok(Some(settings))
        })
        .await
    }

    pub async fn profile(&self) -> Result<Option<Profile>> {
        Ok(self.stored().await?.map(|config| config.profile.clone()))
    }

    pub async fn save(&self, mut configuration: Configuration) -> Result<Profile> {
        let _guard = self.request.try_lock().map_err(|_| Error::Busy)?;
        configuration.validate()?;
        configuration.id = Some(Uuid::new_v4());
        self.with_store(move |entry| {
            let password = Zeroizing::new(
                serde_json::to_string(&configuration).map_err(|_| Error::KeyringUnavailable)?,
            );
            entry
                .set_password(&password)
                .map_err(|_| Error::KeyringUnavailable)?;
            Ok(configuration.profile.clone())
        })
        .await
    }

    pub async fn forget(&self) -> Result<()> {
        let _guard = self.request.try_lock().map_err(|_| Error::Busy)?;
        self.with_store(|entry| match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(Error::KeyringUnavailable),
        })
        .await
    }

    pub async fn ask(
        &self,
        store: &SqliteRoomRepository,
        profile: Profile,
        prompt: &str,
        max_output_tokens: u32,
    ) -> Result<Answer> {
        let _guard = self.request.try_lock().map_err(|_| Error::Busy)?;
        let configuration = self.stored().await?.ok_or(Error::NotConfigured)?;
        // Another window/process might have changed the profile after the user saw the destination.
        if configuration.profile != profile {
            return Err(Error::NotConfigured);
        }
        execute_metered(
            store,
            configuration,
            Uuid::new_v4(),
            prompt,
            max_output_tokens,
        )
        .await
    }

    pub async fn settings(&self, store: &SqliteRoomRepository) -> Result<Option<Settings>> {
        let Some(config) = self.stored().await? else {
            return Ok(None);
        };
        let meter = store
            .local_ai_meter(config.id.unwrap_or_default())
            .await
            .map_err(ledger_error)?;
        Ok(Some(Settings {
            profile: config.profile.clone(),
            budget: config.budget,
            meter,
        }))
    }

    pub async fn offer(&self, max_output_tokens: u32) -> Result<Offer> {
        let config = self.stored().await?.ok_or(Error::NotConfigured)?;
        create_offer(&config, max_output_tokens)
    }

    pub async fn execute_offer(
        &self,
        store: &SqliteRoomRepository,
        request: Uuid,
        offer: &Offer,
        prompt: &str,
        limit: u32,
    ) -> Result<Answer> {
        let _guard = self.request.try_lock().map_err(|_| Error::Busy)?;
        let config = self.stored().await?.ok_or(Error::NotConfigured)?;
        let mut current = create_offer(&config, offer.max_output_tokens)?;
        current.participants.clone_from(&offer.participants);
        if current != *offer || limit > offer.max_output_tokens {
            return Err(Error::NotConfigured);
        }
        execute_metered(store, config, request, prompt, limit).await
    }
}

fn create_offer(config: &Configuration, max_output_tokens: u32) -> Result<Offer> {
    if !(1..=4096).contains(&max_output_tokens) {
        return Err(Error::InvalidOutputLimit);
    }
    let budget = config.budget.ok_or(Error::InvalidBudget)?;
    if budget.reserve(max_output_tokens) > budget.limit {
        return Err(Error::BudgetExceeded);
    }
    Ok(Offer {
        profile_id: config.id.ok_or(Error::NotConfigured)?,
        model: config.profile.model.clone(),
        destination: config.profile.base_url.clone(),
        budget,
        max_output_tokens,
        participants: Vec::new(),
    })
}

fn ledger_error(error: LedgerError) -> Error {
    match error {
        LedgerError::BudgetExceeded => Error::BudgetExceeded,
        LedgerError::Storage => Error::LedgerUnavailable,
    }
}

async fn execute_metered(
    store: &SqliteRoomRepository,
    configuration: Configuration,
    request: Uuid,
    prompt: &str,
    limit: u32,
) -> Result<Answer> {
    completion::validate_input(prompt, limit)?;
    let profile = configuration.id.unwrap_or_default();
    let budget = configuration.budget;
    let reserve = budget.map_or(0, |policy| policy.reserve(limit));
    store
        .reserve_local_ai(profile, request, budget, reserve)
        .await
        .map_err(ledger_error)?;
    let result = completion::complete(configuration, prompt, limit).await;
    if let Ok(answer) = &result {
        if let Some(usage) = answer.usage.as_ref() {
            store
                .settle_local_ai(request, budget, usage)
                .await
                .map_err(ledger_error)?;
        }
    }
    result
}
