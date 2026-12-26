//! Native T3 OAuth. Only the connection address, grant level and expiry live in the profile.
//! Keep one OS keyring entry per profile so test and preview installs stay isolated.
use likh_t3::{self as t3, KeyringStore, Origin, SignIn, T3Client, TokenStore};
use serde_json::{Value, json};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub struct Account {
    file: PathBuf,
    service: String,
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum Link {
    Automatic,
    Off,
    ReadOnly,
    Operate,
    Expired,
}

fn local() -> Result<Origin, String> {
    let dir = t3::locate::t3_home().ok_or("Cannot locate the T3 home folder.")?;
    t3::locate::local_origin(&dir).map_err(|e| e.to_string())
}

impl Account {
    pub fn new(profile: &Path) -> Self {
        let mut hasher = DefaultHasher::new();
        profile.hash(&mut hasher);
        Self { file: profile.join("t3-link.json"), service: format!("app.likh.live.t3.{:016x}", hasher.finish()) }
    }
    fn store(&self) -> KeyringStore {
        KeyringStore::new(&self.service)
    }
    fn metadata(&self) -> Result<Value, String> {
        let data = fs::read(&self.file).map_err(|_| "Can't read the T3 connection. Connect again.")?;
        serde_json::from_slice(&data).map_err(|_| "Invalid T3 connection. Connect again.".into())
    }
    fn origin(&self) -> Result<Origin, String> {
        let data = self.metadata()?;
        let origin = Origin::parse(data["origin"].as_str().unwrap_or(""))
            .map_err(|_| "Reconnect T3 from the Live tab.".to_string())?;
        if !origin.is_loopback() {
            return Err("Use T3 on this computer.".into());
        }
        Ok(origin)
    }
    pub fn state(&self) -> Link {
        if matches!(self.file.try_exists(), Ok(false)) {
            return Link::Automatic;
        }
        let Ok(meta) = self.metadata() else { return Link::Expired };
        if meta["off"] == true {
            return Link::Off;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        if meta["expires"].as_u64().unwrap_or(0) <= now {
            return Link::Expired;
        }
        if meta["operate"] == true { Link::Operate } else { Link::ReadOnly }
    }
    pub fn route(&self) -> Option<Route> {
        if self.state() == Link::Automatic {
            return None;
        }
        Some(Route { account: Some(self.clone()), client: None })
    }
    fn write(&self, meta: &Value) -> Result<(), String> {
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        fs::write(&self.file, meta.to_string()).map_err(|e| e.to_string())
    }
    /// The app opens the grant page in response to a settings click, never a model request.
    pub fn sign_in(&self, open: impl FnOnce(&str) -> Result<(), String>) -> Result<Link, String> {
        let origin = local()?;
        let auth = SignIn::start(&origin, "Likh Live").map_err(|e| e.to_string())?;
        open(auth.authorize_url())?;
        let grant = auth.finish(Duration::from_secs(180)).map_err(|e| e.to_string())?;
        if local().as_ref() != Ok(&origin) {
            return Err("The T3 server changed while connecting. Start again.".into());
        }
        let store = self.store();
        let meta = json!({"origin":origin.as_str(),"operate":grant.can_operate(),"expires":grant.expires_at_unix()});
        if let Err(e) = store.save(&grant) {
            let _ = t3::revoke(&grant);
            return Err(e.to_string());
        }
        if let Err(error) = self.write(&meta) {
            let _ = t3::disconnect(&store, &origin);
            return Err(error);
        }
        Ok(self.state())
    }
    pub fn disconnect(&self) -> Result<Link, String> {
        let saved = self.origin();
        self.write(&json!({"off":true}))?;
        if let Ok(origin) = saved {
            let store = self.store();
            if local().as_ref() == Ok(&origin) {
                t3::disconnect(&store, &origin)
                    .map_err(|_| "Disconnected locally. Check Connections in T3 to confirm revocation.")?;
            } else {
                store.forget(&origin).map_err(|e| e.to_string())?;
                return Err("Forgot the local sign-in. Revoke Likh in T3 when it's running again.".into());
            }
        }
        Ok(Link::Off)
    }
}

pub struct Route {
    account: Option<Account>,
    client: Option<T3Client>,
}
impl Route {
    /// Accept a pre-authorized client (also used against an isolated test server).
    pub fn connected(client: T3Client) -> Self {
        Self { account: None, client: Some(client) }
    }
    pub(crate) fn client(&mut self) -> Result<&mut T3Client, String> {
        if let Some(account) = &self.account {
            match account.state() {
                Link::Automatic | Link::Off => return Err("T3 is disconnected. Connect in Live settings.".into()),
                Link::Expired => return Err("Reconnect T3 in Live settings.".into()),
                _ => {}
            }
            let origin = account.origin()?;
            if origin != local()? {
                return Err("T3 changed address. Reconnect in Live settings.".into());
            }
            if self.client.is_none() {
                self.client = Some(t3::connect_saved(&account.store(), &origin).map_err(|e| e.to_string())?);
            }
        }
        self.client.as_mut().ok_or_else(|| "Connect T3 in Live settings.".into())
    }
    pub(crate) fn allow_write(&mut self) -> Result<(), String> {
        if !self.client()?.can_operate() {
            return Err("T3 allowed read-only access. No changes were sent.".into());
        }
        Ok(())
    }
    pub(crate) fn reset(&mut self) {
        if self.account.is_some() {
            self.client = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnect_never_falls_through_to_cli() {
        let folder = std::env::temp_dir().join(format!("likh-account-{}", crate::util::uuid()));
        let account = Account::new(&folder);
        assert!(account.route().is_none());
        account.write(&json!({"origin":"https://other.example","expires":0})).expect("save metadata");
        assert!(account.origin().is_err());
        assert_eq!(account.state(), Link::Expired);
        assert!(account.route().is_some());
        assert_eq!(account.disconnect(), Ok(Link::Off));
        let mut route = account.route().expect("stay off");
        assert!(route.client().is_err());
        let sessions = crate::Sessions::new().with_t3(route);
        assert!(sessions.approval("t3_thread_start", &json!({"title":"x","project":"p"})).is_err());
        assert!(!sessions.codex_running());
        let _ = fs::remove_file(&account.file);
        let _ = fs::remove_dir(folder);
    }
}
