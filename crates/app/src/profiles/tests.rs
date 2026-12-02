use std::cell::RefCell;
use std::collections::BTreeMap;

use super::*;
use crate::publish::tests::{Stub, reply, stub};

pub(crate) const TOKEN_A: &str = "dp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(crate) const TOKEN_B: &str = "dp_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const OLD: &str = "dp_0123456789abcdef0123456789abcdef01234567";
const SITE: &str = "https://tours.example.com";

/// A credential store in memory. It can be locked, refuse writes to one entry, or keep
/// something else than what it was given; it logs every write and delete.
#[derive(Default)]
pub(crate) struct FakeKeys {
    pub(crate) entries: RefCell<BTreeMap<String, String>>,
    pub(crate) locked: bool,
    pub(crate) refuse_write: Option<String>,
    pub(crate) refuse_delete: bool,
    /// Refuse to delete this one entry only.
    pub(crate) refuse_delete_of: Option<String>,
    pub(crate) garble: bool,
    pub(crate) log: RefCell<Vec<String>>,
}

impl FakeKeys {
    pub(crate) fn with(entries: &[(&str, &str)]) -> FakeKeys {
        let f = FakeKeys::default();
        for (k, v) in entries {
            f.entries.borrow_mut().insert(k.to_string(), v.to_string());
        }
        f
    }
    pub(crate) fn at(&self, key: &str) -> Option<String> {
        self.entries.borrow().get(key).cloned()
    }
    pub(crate) fn keys(&self) -> Vec<String> {
        self.entries.borrow().keys().cloned().collect()
    }
}

const LOCKED: &str = "Could not use the credential store: the credential store is locked or not reachable.";

impl KeyStore for FakeKeys {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        if self.locked {
            return Err(LOCKED.into());
        }
        Ok(self.at(key))
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        if self.locked || self.refuse_write.as_deref() == Some(key) {
            return Err(LOCKED.into());
        }
        self.log.borrow_mut().push(format!("set {key}"));
        let kept = if self.garble { "dp_ffffffffffffffffffffffffffffffffffffffff".to_string() } else { secret.to_string() };
        self.entries.borrow_mut().insert(key.to_string(), kept);
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        if self.locked || self.refuse_delete || self.refuse_delete_of.as_deref() == Some(key) {
            return Err(LOCKED.into());
        }
        self.log.borrow_mut().push(format!("delete {key}"));
        self.entries.borrow_mut().remove(key);
        Ok(())
    }
}

fn first_key() -> String {
    profile_key(MIGRATED_ID)
}

/// Settings as a version before profiles left them: an address, and the token tied to it.
fn old_settings() -> Settings {
    let mut s = Settings::default();
    (s.publish_server, s.publish_saved_for, s.publish_binding_settled) = (SITE.into(), Some(SITE.into()), true);
    s
}

/// The identity today's sites give: the workspace's name only.
pub(crate) fn named(workspace: &str) -> Identity {
    Identity { workspace: format!("name:{workspace}"), account: None }
}

/// The identity a site that sends ids gives.
pub(crate) fn ided(workspace_id: &str, account_id: &str) -> Identity {
    Identity { workspace: format!("id:{workspace_id}"), account: Some(format!("id:{account_id}")) }
}

const WS_ID: &str = "ws_0123456789abcdef01234567";

/// A profile; its identity is recorded from the names when the workspace is given.
fn profile(id: &str, name: &str, server: &str, account: Option<&str>, workspace: Option<&str>) -> Profile {
    Profile { id: id.into(), name: name.into(), server: server.into(), account: account.map(str::to_string), workspace: workspace.map(str::to_string), identity: workspace.map(named), state: State::Ready, named: true }
}

fn book(list: Vec<Profile>, active: &str) -> Book {
    Book { list, active: Some(active.into()), legacy: None }
}

fn ws(name: &str, id: Option<&str>, account: Option<&str>) -> Workspace {
    Workspace { name: name.into(), version: None, id: id.map(str::to_string), account: account.map(str::to_string), stamp_uploads: false }
}

// ---- 5. The update that adds profiles ----

#[test]
fn the_old_connection_becomes_the_first_profile_without_a_new_sign_in() {
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD)]);
    let mut s = old_settings();
    assert_eq!(migrate(&mut s, &store), Ok(Some("tours.example.com".into())));
    assert!(s.profiles_migrated);
    assert_eq!(s.profiles, vec![Profile { id: MIGRATED_ID.into(), name: "tours.example.com".into(), server: SITE.into(), account: None, workspace: None, identity: None, state: State::Ready, named: false }]);
    assert_eq!((s.active_profile.as_deref(), s.legacy_profile.as_deref()), (Some(MIGRATED_ID), Some(MIGRATED_ID)));
    assert_eq!(store.at(&first_key()).as_deref(), Some(OLD), "the token is in the profile's own entry");
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some(OLD), "the old entry stays until the settings are saved");
    // The app saved the settings: now the old entry goes, and only then.
    assert_eq!(remove_legacy(&s, &store), Ok(true));
    assert_eq!(store.keys(), vec![first_key()]);
    assert_eq!(store.at(&first_key()).as_deref(), Some(OLD));
}

#[test]
fn the_migration_is_safe_to_run_twice() {
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD)]);
    let mut s = old_settings();
    migrate(&mut s, &store).unwrap();
    let after_first = (s.profiles.clone(), s.active_profile.clone());
    let writes = store.log.borrow().len();
    assert_eq!(migrate(&mut s, &store), Ok(None));
    assert_eq!((s.profiles.clone(), s.active_profile.clone()), after_first);
    assert_eq!(store.log.borrow().len(), writes, "a second run writes nothing");
    assert_eq!(remove_legacy(&s, &store), Ok(true));
    assert_eq!(remove_legacy(&s, &store), Ok(false));
    assert_eq!(store.at(&first_key()).as_deref(), Some(OLD));
}

#[test]
fn a_migration_cut_off_before_the_settings_were_saved_is_finished_by_the_next_start() {
    // Cut off after the copy: the settings on disk still say nothing of profiles.
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD)]);
    let on_disk = old_settings();
    let mut lost = on_disk.clone();
    migrate(&mut lost, &store).unwrap();
    let mut s = on_disk.clone();
    assert_eq!(migrate(&mut s, &store), Ok(Some("tours.example.com".into())));
    assert_eq!(s.profiles.len(), 1);
    assert_eq!(store.at(&first_key()).as_deref(), Some(OLD));

    // Cut off with the old entry already gone (a save that was lost after it): the copy is used.
    let store = FakeKeys::with(&[(&first_key(), OLD)]);
    let mut s = on_disk.clone();
    assert_eq!(migrate(&mut s, &store), Ok(Some("tours.example.com".into())));
    assert_eq!((s.profiles.len(), s.active_profile.as_deref()), (1, Some(MIGRATED_ID)));
    assert_eq!(store.at(&first_key()).as_deref(), Some(OLD));

    // The settings were saved, the old entry not yet removed: the next start removes it.
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD)]);
    let mut s = on_disk;
    migrate(&mut s, &store).unwrap();
    assert_eq!(migrate(&mut s, &store), Ok(None));
    assert_eq!(remove_legacy(&s, &store), Ok(true));
    assert_eq!(store.keys(), vec![first_key()]);
}

#[test]
fn a_migration_that_cannot_confirm_the_copy_changes_nothing_and_keeps_the_old_token() {
    for store in [FakeKeys { refuse_write: Some(first_key()), ..FakeKeys::with(&[(LEGACY_KEY, OLD)]) }, FakeKeys { garble: true, ..FakeKeys::with(&[(LEGACY_KEY, OLD)]) }, FakeKeys { locked: true, ..FakeKeys::with(&[(LEGACY_KEY, OLD)]) }] {
        let mut s = old_settings();
        let before = s.clone();
        let e = migrate(&mut s, &store).unwrap_err();
        assert!(e.starts_with("Could not use the credential store"), "{e}");
        assert!(!e.contains(OLD));
        assert!(!s.profiles_migrated && s.profiles.is_empty() && s.active_profile.is_none());
        assert_eq!(toml::to_string(&s).unwrap(), toml::to_string(&before).unwrap());
        assert_eq!(store.entries.borrow().get(LEGACY_KEY).map(String::as_str), Some(OLD), "the old token is never lost");
        // The old entry is never removed while the migration has not run.
        assert!(!remove_legacy(&s, &store).unwrap_or(false));
        assert_eq!(store.entries.borrow().get(LEGACY_KEY).map(String::as_str), Some(OLD));
    }
}

#[test]
fn without_an_old_connection_no_profile_is_made_and_an_unusable_old_entry_goes() {
    // No address the token was tied to: nothing to carry over, and the old entry, which can
    // never be used, goes once the settings were saved.
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD)]);
    let mut s = old_settings();
    s.publish_saved_for = Some(String::new());
    assert_eq!(migrate(&mut s, &store), Ok(None));
    assert!(s.profiles_migrated && s.profiles.is_empty() && s.active_profile.is_none() && s.legacy_profile.is_none());
    assert_eq!(remove_legacy(&s, &store), Ok(true));
    assert!(store.entries.borrow().is_empty());
    // An address, but no token.
    let store = FakeKeys::default();
    let mut s = old_settings();
    assert_eq!(migrate(&mut s, &store), Ok(None));
    assert!(s.profiles_migrated && s.profiles.is_empty() && s.legacy_profile.is_none());
    assert_eq!(remove_legacy(&s, &store), Ok(false));
    assert!(store.log.borrow().is_empty());
}

#[test]
fn the_settings_file_holds_the_profiles_and_no_token() {
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD)]);
    let mut s = old_settings();
    migrate(&mut s, &store).unwrap();
    let mut b = Book::of(&s);
    b.list.push(Profile { state: State::SignInAgain, ..profile("pabc", "customer1 test", "http://localhost:3000", Some("customer"), Some("customer1")) });
    b.write_to(&mut s);
    let text = toml::to_string_pretty(&s).unwrap();
    assert!(!text.to_ascii_lowercase().contains("token") && !text.contains(OLD) && !text.contains("dp_"), "{text}");
    assert!(text.contains("sign_in_again"), "{text}");
    let back: Settings = toml::from_str(&text).unwrap();
    assert_eq!(Book::of(&back), b);
    assert!(back.profiles_migrated);
    // A file from before profiles reads as not migrated, with none.
    let old: Settings = toml::from_str("publish_server = \"https://tours.example.com\"\n").unwrap();
    assert!(!old.profiles_migrated && old.profiles.is_empty() && old.active_profile.is_none() && old.legacy_profile.is_none());
}

// ---- 10. A migration that turns out to be an account another profile has ----

#[test]
fn the_first_profile_is_joined_to_a_profile_of_the_same_identity() {
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD), ("profile-pa", TOKEN_A)]);
    let mut b = Book {
        list: vec![
            Profile { identity: None, workspace: None, named: false, ..profile(MIGRATED_ID, "tours.example.com", SITE, None, None) },
            Profile { identity: Some(ided(WS_ID, "42")), ..profile("pa", "Acme", SITE, Some("robin"), Some("Acme")) },
        ],
        active: Some(MIGRATED_ID.into()),
        legacy: Some(MIGRATED_ID.into()),
    };
    // Before its first check nothing can be said: no identity, no twin.
    assert_eq!(twin_of(&b, MIGRATED_ID), None);
    // An answer that names the workspace only: still not enough.
    note_check(&mut b, MIGRATED_ID, SITE, &ws("Acme", None, None));
    assert_eq!(twin_of(&b, MIGRATED_ID), None);
    // One from a site that sends ids, naming the same account: it is the same, and is joined to it.
    note_check(&mut b, MIGRATED_ID, SITE, &ws("Acme", Some(WS_ID), Some("42")));
    assert_eq!(twin_of(&b, MIGRATED_ID).as_deref(), Some("pa"));
    attach(&mut b, &store, MIGRATED_ID, "pa").unwrap();
    assert_eq!(b.list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["pa"]);
    assert_eq!((b.active.as_deref(), b.legacy.as_deref()), (Some("pa"), Some("pa")));
    assert_eq!(store.at("profile-pa").as_deref(), Some(OLD), "the twin takes the token the check just proved");
    assert_eq!(store.at(&first_key()), None, "the copy goes");
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some(OLD), "the old entry stays: no profile holds a copy of it");
    // Recordings linked before profiles belong to it now.
    assert_eq!(owner_of(&b, ""), Owner::Active);
}

/// The first profile, checked and found to be account 42 of workspace WS_ID, and its twin `pa`.
fn twins(twin_state: State) -> Book {
    Book {
        list: vec![
            Profile { identity: Some(ided(WS_ID, "42")), ..profile(MIGRATED_ID, "Acme · tours.example.com", SITE, None, Some("Acme")) },
            Profile { identity: Some(ided(WS_ID, "42")), state: twin_state, ..profile("pa", "Acme", SITE, Some("robin"), Some("Acme")) },
        ],
        active: Some(MIGRATED_ID.into()),
        legacy: Some(MIGRATED_ID.into()),
    }
}

#[test]
fn a_join_never_matches_without_ids_on_both_sides() {
    // The same name-based identity (today's sites) is no proof of one account.
    let store = FakeKeys::with(&[(&first_key(), OLD), ("profile-pa", TOKEN_A)]);
    let mut b = twins(State::Ready);
    for p in b.list.iter_mut() {
        p.identity = Some(named("Acme"));
    }
    assert_eq!(twin_of(&b, MIGRATED_ID), None);
    let before = b.clone();
    attach(&mut b, &store, MIGRATED_ID, "pa").unwrap();
    assert_eq!(b, before, "no join");
    assert_eq!(store.keys(), vec![first_key(), "profile-pa".to_string()]);
    // Ids on one side only: no join either.
    let mut b = twins(State::Ready);
    b.list[1].identity = Some(named("Acme"));
    assert_eq!(twin_of(&b, MIGRATED_ID), None);
    let before = b.clone();
    attach(&mut b, &store, MIGRATED_ID, "pa").unwrap();
    assert_eq!(b, before);
}

#[test]
fn a_join_moves_the_working_token_into_a_twin_that_cannot_be_used() {
    for (state, twin_token) in [(State::SignInAgain, Some(TOKEN_A)), (State::Ready, None), (State::SignInAgain, None)] {
        let store = FakeKeys::with(&[(&first_key(), OLD)]);
        if let Some(t) = twin_token {
            store.entries.borrow_mut().insert("profile-pa".into(), t.into());
        }
        let mut b = twins(state);
        attach(&mut b, &store, MIGRATED_ID, "pa").unwrap();
        assert_eq!(b.list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["pa"], "{state:?} {twin_token:?}");
        assert_eq!(b.get("pa").unwrap().state, State::Ready);
        assert_eq!(store.at("profile-pa").as_deref(), Some(OLD), "the only working token is never lost");
        assert_eq!(store.at(&first_key()), None);
    }
}

#[test]
fn a_join_into_a_ready_twin_with_a_revoked_token_gives_it_the_verified_token() {
    // The twin looks usable (Ready, with an entry), but its token was revoked on the site.
    let store = FakeKeys::with(&[(&first_key(), OLD), ("profile-pa", TOKEN_A)]);
    let mut b = twins(State::Ready);
    attach(&mut b, &store, MIGRATED_ID, "pa").unwrap();
    assert_eq!(b.list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["pa"]);
    assert_eq!(store.at("profile-pa").as_deref(), Some(OLD), "the first profile's just-verified token");
    assert_eq!(store.at(&first_key()), None);
    // And when that cannot be confirmed, nothing is joined: both stay as they were.
    let store = FakeKeys { garble: true, ..FakeKeys::with(&[(&first_key(), OLD), ("profile-pa", TOKEN_A)]) };
    let mut b = twins(State::Ready);
    let before = b.clone();
    let _ = attach(&mut b, &store, MIGRATED_ID, "pa");
    assert_eq!(b, before);
    assert_eq!(store.at(&first_key()).as_deref(), Some(OLD));
}

/// What the coming platform answers for a token made before the change: a workspace id, no account.
const ACCOUNT_NULL: &str = r#"{"workspace":"Acme","version":"0.1.63","workspace_id":"ws_0123456789abcdef01234567","account_id":null}"#;

fn ws_only() -> Identity {
    Identity { workspace: format!("id:{WS_ID}"), account: None }
}

#[test]
fn a_null_account_id_gives_a_workspace_id_only_identity() {
    let s = me_stub(200, ACCOUNT_NULL);
    let c = checked(&s.base, signed_in("robin"), Secret::new(TOKEN_A.into())).unwrap();
    assert_eq!(c.identity, ws_only());
    assert!(!c.identity.complete());
    // The same answer with the account left out altogether.
    let s = me_stub(200, r#"{"workspace":"Acme","version":"0.1.63","workspace_id":"ws_0123456789abcdef01234567"}"#);
    assert_eq!(checked(&s.base, SignedIn::default(), Secret::new(TOKEN_A.into())).unwrap().identity, ws_only());
}

#[test]
fn a_workspace_id_only_identity_upgrades_in_place_and_matches_nothing_meanwhile() {
    let s = me_stub(200, ACCOUNT_NULL);
    let c = checked(&s.base, signed_in("robin"), Secret::new(TOKEN_A.into())).unwrap();
    let store = FakeKeys::default();
    let mut b = Book::default();
    let first = save_new(&mut b, &store, c, "").unwrap();
    // (b) Add profile never matches it: the same answer again is another profile.
    let again = checked(&s.base, signed_in("robin"), Secret::new(TOKEN_B.into())).unwrap();
    assert!(find_same(&b, &again).is_none());
    let second = save_new(&mut b, &store, again, "").unwrap();
    // … and two such profiles are no twins.
    b.legacy = Some(first.clone());
    assert_eq!(twin_of(&b, &first), None);
    // (a) A later answer for the same token carrying the account id upgrades it in place.
    assert!(note_check(&mut b, &first, &s.base, &ws("Acme", Some(WS_ID), Some("acc-1"))));
    assert_eq!(b.get(&first).unwrap().identity, Some(ided(WS_ID, "acc-1")));
    // An answer with a null account again keeps the recorded one.
    assert!(!note_check(&mut b, &first, &s.base, &ws("Acme", Some(WS_ID), None)));
    assert_eq!(b.get(&first).unwrap().identity, Some(ided(WS_ID, "acc-1")));
    // (c) It renews by the exact workspace id, whoever's account the new token names.
    mark_refused(&mut b, &second);
    let other_ws = Candidate::with_ids(&s.base, "Acme", "ws_ffffffffffffffffffffffff", "acc-2", TOKEN_A);
    assert!(matches!(renew(&mut b, &store, &second, other_ws).unwrap(), Renewal::OtherAccount(_)));
    let by_name_only = Candidate::for_test(&s.base, Some("robin"), "Acme", TOKEN_A);
    assert!(matches!(renew(&mut b, &store, &second, by_name_only).unwrap(), Renewal::OtherAccount(_)), "never by name");
    let same_ws = Candidate::with_ids(&s.base, "Acme", WS_ID, "acc-2", TOKEN_A);
    assert!(matches!(renew(&mut b, &store, &second, same_ws).unwrap(), Renewal::Renewed(_)));
    assert_eq!(b.get(&second).unwrap().identity, Some(ided(WS_ID, "acc-2")));
}

#[test]
fn account_names_are_compared_without_regard_to_case_and_the_newest_spelling_is_kept() {
    let store = FakeKeys::with(&[("profile-pc", OLD)]);
    let mut b = book(vec![Profile { state: State::SignInAgain, ..profile("pc", "c", SITE, Some("Ölaf.Customer"), Some("Acme")) }], "pc");
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("ölaf.customer"), "Acme", TOKEN_A)).unwrap(), Renewal::Renewed(_)));
    assert_eq!(b.get("pc").unwrap().account.as_deref(), Some("ölaf.customer"));
    // A different name in any case is still another account.
    mark_refused(&mut b, "pc");
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("OLAF.CUSTOMER2"), "Acme", TOKEN_B)).unwrap(), Renewal::OtherAccount(_)));
}

#[test]
fn a_join_that_cannot_confirm_the_moved_token_does_not_happen() {
    let store = FakeKeys { garble: true, ..FakeKeys::with(&[(&first_key(), OLD)]) };
    let mut b = twins(State::SignInAgain);
    let before = b.clone();
    let _ = attach(&mut b, &store, MIGRATED_ID, "pa");
    assert_eq!(b, before, "no join");
    assert_eq!(store.at(&first_key()).as_deref(), Some(OLD), "the working token stays where it was");
}

// ---- D. The old entry ----

#[test]
fn the_old_entry_goes_only_while_a_profile_holds_a_working_copy_of_it() {
    let migrated = || {
        let mut s = old_settings();
        s.profiles_migrated = true;
        s.legacy_profile = Some(MIGRATED_ID.into());
        s.profiles = vec![profile(MIGRATED_ID, "A", SITE, None, None)];
        s
    };
    // An older version wrote another token into the old entry meanwhile, and the first profile
    // waits for a sign-in: the old entry is left as it is.
    let store = FakeKeys::with(&[(LEGACY_KEY, TOKEN_B), (&first_key(), OLD)]);
    let mut s = migrated();
    s.profiles[0].state = State::SignInAgain;
    assert_eq!(remove_legacy(&s, &store), Ok(false));
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some(TOKEN_B));
    // The same with the profile usable: still no profile holds a copy of that token.
    let s = migrated();
    assert_eq!(remove_legacy(&s, &store), Ok(false));
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some(TOKEN_B));
    // The first profile was removed and no other holds the token: kept.
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD)]);
    let mut s = migrated();
    s.profiles.clear();
    assert_eq!(remove_legacy(&s, &store), Ok(false));
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some(OLD));
    // A profile holds exactly it: it goes.
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD)]);
    assert_eq!(remove_legacy(&migrated(), &store), Ok(true));
    assert_eq!(store.keys(), vec![first_key()]);
}

#[test]
fn removing_the_first_profile_leaves_an_old_entry_that_is_another_token() {
    let store = FakeKeys::with(&[(LEGACY_KEY, TOKEN_B), (&first_key(), OLD)]);
    let mut b = book(vec![profile(MIGRATED_ID, "A", SITE, None, None)], MIGRATED_ID);
    b.legacy = Some(MIGRATED_ID.into());
    remove(&mut b, &store, MIGRATED_ID).unwrap();
    assert_eq!(store.keys(), vec![LEGACY_KEY.to_string()]);
}

#[test]
fn a_change_on_a_copy_keeps_an_identity_and_a_refusal_recorded_meanwhile_on_the_same_profile() {
    let before = book(vec![profile("pa", "A", SITE, None, Some("Acme"))], "pa");
    // Meanwhile: the check recorded the ids, and a request was refused.
    let mut current = before.clone();
    current.list[0].identity = Some(ided(WS_ID, "acc-a"));
    mark_refused(&mut current, "pa");
    // The change on the copy touched the same profile otherwise (its display name).
    let mut new = before.clone();
    new.list[0].account = Some("robin".into());
    let merged = merge(&before, &current, &new);
    let pa = merged.get("pa").unwrap();
    assert_eq!((pa.identity.clone(), pa.state, pa.account.as_deref()), (Some(ided(WS_ID, "acc-a")), State::SignInAgain, Some("robin")));
    // A change that replaced the token (a renewal: Ready again, identity recorded) wins.
    let mut renewed = before.clone();
    renewed.list[0].identity = Some(ided(WS_ID, "acc-a"));
    let mut waiting = before.clone();
    mark_refused(&mut waiting, "pa");
    let merged = merge(&waiting, &{ let mut c = waiting.clone(); c.list[0].workspace = Some("Acme 2".into()); c }, &renewed);
    assert_eq!(merged.get("pa").unwrap().state, State::Ready);
}

// ---- 3. Adding a profile ----

fn me_stub(status: u16, body: &'static str) -> Stub {
    stub(move |req, _| if req.line == "GET /api/v1/me" { reply(status, body) } else { reply(404, "") })
}

fn signed_in(name: &str) -> SignedIn {
    SignedIn { name: Some(name.into()) }
}

#[test]
fn the_check_asks_the_site_with_the_new_token_and_says_why_it_failed() {
    let s = me_stub(200, r#"{"workspace":"customer1","version":"0.1.9"}"#);
    let c = checked(&s.base, signed_in("customer@mythicshot.test"), Secret::new(TOKEN_A.into())).unwrap();
    assert_eq!((c.server.as_str(), c.account.as_deref(), c.workspace.as_str()), (s.base.as_str(), Some("customer@mythicshot.test"), "customer1"));
    assert_eq!(c.identity, named("customer1"), "today's sites: the workspace's name only, never the user name");
    assert_eq!(s.requests()[0].auth.as_deref(), Some(format!("Bearer {TOKEN_A}").as_str()));
    assert!(!format!("{c:?}").contains(TOKEN_A), "the token is never in a Debug print");
    // Only a refusal says the site did not accept it.
    let refused = me_stub(401, "");
    assert_eq!(checked(&refused.base, SignedIn::default(), Secret::new(TOKEN_A.into())).unwrap_err(), NOT_SAVED);
    // Anything else says what the app says of that failure, after the first sentence.
    let not_a_site = me_stub(404, "<html>");
    let page = me_stub(200, "<html>hello</html>");
    for (server, rest) in [
        (not_a_site.base.as_str(), "Could not check the server: the server answered HTTP 404."),
        (page.base.as_str(), "Could not check the server: the server's answer was not understood."),
        ("http://tours.example.com", "The server address must start with https:// (http:// is only for localhost)."),
    ] {
        let e = checked(server, SignedIn::default(), Secret::new(TOKEN_A.into())).unwrap_err();
        assert_eq!(e, format!("{NOT_SAVED_LEAD} {rest}"), "{server}");
        assert!(!e.contains(NOT_ACCEPTED) && !e.contains("dp_"));
    }
    let e = checked("http://127.0.0.1:1", SignedIn::default(), Secret::new(TOKEN_A.into())).unwrap_err();
    assert!(e.starts_with(&format!("{NOT_SAVED_LEAD} Could not check the server: ")) && !e.contains(NOT_ACCEPTED), "{e}");
}

#[test]
fn the_identity_is_the_sites_ids_when_it_gives_them() {
    // The coming platform version: `workspace_id` and `account_id` beside the workspace's name.
    let s = me_stub(200, r#"{"workspace":"customer1","version":"0.2.0","workspace_id":"ws_0123456789abcdef01234567","account_id":"acc-9f"}"#);
    let c = checked(&s.base, signed_in("customer"), Secret::new(TOKEN_A.into())).unwrap();
    assert_eq!(c.identity, ided(WS_ID, "acc-9f"));
    assert_eq!((c.workspace.as_str(), c.account.as_deref()), ("customer1", Some("customer")));
    // Today's answer, with its addresses: the name only.
    let s = me_stub(200, r#"{"workspace":"customer1","version":"0.1.9","addresses":{"tours":"https://t.example.com","app":"https://a.example.com"}}"#);
    assert_eq!(checked(&s.base, signed_in("customer"), Secret::new(TOKEN_A.into())).unwrap().identity, named("customer1"));
    // An account id without a workspace id is not taken: the name decides then.
    let s = me_stub(200, r#"{"workspace":"customer1","account_id":"acc-9f"}"#);
    assert_eq!(checked(&s.base, SignedIn::default(), Secret::new(TOKEN_A.into())).unwrap().identity, named("customer1"));
}

#[test]
fn save_profile_stores_the_token_confirms_it_and_only_then_adds_the_profile() {
    let store = FakeKeys::default();
    let mut b = Book::default();
    let id = save_new(&mut b, &store, Candidate::for_test("http://localhost:3000", Some("customer"), "customer1", TOKEN_A), "  customer1 test ").unwrap();
    assert_eq!(b.active.as_deref(), Some(id.as_str()));
    assert_eq!(b.list, vec![Profile { id: id.clone(), name: "customer1 test".into(), server: "http://localhost:3000".into(), account: Some("customer".into()), workspace: Some("customer1".into()), identity: Some(named("customer1")), state: State::Ready, named: true }]);
    assert_eq!(store.at(&profile_key(&id)).as_deref(), Some(TOKEN_A));
    assert!(id.starts_with('p') && id.len() == 17 && id != MIGRATED_ID);
    // An empty name is the default one.
    let id2 = save_new(&mut b, &store, Candidate::for_test("https://app.mythicshot.com", None, "customer1", TOKEN_B), "").unwrap();
    assert_ne!(id, id2);
    assert_eq!(b.get(&id2).unwrap().name, "customer1 · Cloud");
}

#[test]
fn a_save_the_store_cannot_confirm_leaves_no_profile_and_no_token() {
    let mut b = Book::default();
    for store in [FakeKeys { garble: true, ..FakeKeys::default() }, FakeKeys { locked: true, ..FakeKeys::default() }] {
        let e = save_new(&mut b, &store, Candidate::for_test(SITE, None, "Acme", TOKEN_A), "Acme").unwrap_err();
        assert!(e.starts_with("Could not use the credential store") && !e.contains(TOKEN_A), "{e}");
        assert!(b.list.is_empty() && b.active.is_none());
        assert!(store.entries.borrow().is_empty(), "a token stored half-way is removed again");
    }
}

#[test]
fn a_second_profile_for_the_same_site_and_account_is_not_made_once_the_site_sends_ids() {
    let store = FakeKeys::default();
    let app = "https://app.mythicshot.com";
    let mut b = book(vec![Profile { identity: Some(ided(WS_ID, "acc-robin")), ..profile("pa", "Robin · mythicshot.com", app, Some("robin"), Some("robin's workspace")) }], "pa");
    let c = Candidate::with_ids("https://app.mythicshot.com/", "robin's workspace", WS_ID, "acc-robin", TOKEN_A);
    assert_eq!(find_same(&b, &c).map(|p| p.id.as_str()), Some("pa"));
    assert_eq!(save_new(&mut b, &store, c, "again").unwrap_err(), exists("Robin · mythicshot.com"));
    assert_eq!(b.list.len(), 1);
    assert!(store.entries.borrow().is_empty());
    // Another account, another workspace or another site is another profile; and the same names
    // without ids never match an identity that has ids.
    for c in [
        Candidate::with_ids(app, "robin's workspace", WS_ID, "acc-customer", TOKEN_A),
        Candidate::with_ids(app, "robin's workspace", "ws_ffffffffffffffffffffffff", "acc-robin", TOKEN_A),
        Candidate::with_ids("http://localhost:3000", "robin's workspace", WS_ID, "acc-robin", TOKEN_A),
        Candidate::for_test(app, Some("robin"), "robin's workspace", TOKEN_A),
    ] {
        assert!(find_same(&b, &c).is_none(), "{c:?}");
    }
}

#[test]
fn two_accounts_of_one_site_are_two_profiles() {
    let store = FakeKeys::default();
    let mut b = Book::default();
    let a = save_new(&mut b, &store, Candidate::for_test(SITE, Some("robin"), "Acme", TOKEN_A), "").unwrap();
    let c = save_new(&mut b, &store, Candidate::for_test(SITE, Some("customer"), "Acme", TOKEN_B), "").unwrap();
    assert_ne!(a, c);
    assert_eq!(b.list.len(), 2);
    assert_eq!((store.at(&profile_key(&a)).as_deref(), store.at(&profile_key(&c)).as_deref()), (Some(TOKEN_A), Some(TOKEN_B)));
    // Today's sites cannot say who an account is: the same account again is a third profile,
    // never claimed as a match.
    let again = Candidate::for_test(SITE, Some("robin"), "Acme", TOKEN_A);
    assert!(find_same(&b, &again).is_none());
    save_new(&mut b, &store, again, "").unwrap();
    assert_eq!(b.list.len(), 3);
}

#[test]
fn a_profile_without_a_full_identity_is_never_matched_by_a_new_sign_in() {
    let store = FakeKeys::with(&[(&first_key(), OLD)]);
    // The migrated profile before any check, and one whose site never named the account.
    for identity in [None, Some(named("Acme"))] {
        let mut b = book(vec![Profile { identity: identity.clone(), state: State::SignInAgain, ..profile(MIGRATED_ID, "Robin", SITE, None, None) }], MIGRATED_ID);
        let c = Candidate::for_test(SITE, Some("robin"), "Acme", TOKEN_A);
        assert!(find_same(&b, &c).is_none(), "{identity:?}");
        // "Add profile" makes a profile of its own; the waiting one keeps its token.
        let id = save_new(&mut b, &store, c, "").unwrap();
        assert_ne!(id, MIGRATED_ID);
        assert_eq!(store.at(&first_key()).as_deref(), Some(OLD));
        assert_eq!(b.get(MIGRATED_ID).unwrap().state, State::SignInAgain);
    }
    // Its own "Sign in again" renews it and records the identity.
    let store = FakeKeys::with(&[(&first_key(), OLD)]);
    let mut b = book(vec![Profile { identity: Some(named("Acme")), state: State::SignInAgain, ..profile(MIGRATED_ID, "Robin", SITE, None, None) }], MIGRATED_ID);
    assert!(matches!(renew(&mut b, &store, MIGRATED_ID, Candidate::for_test(SITE, Some("robin"), "Acme", TOKEN_A)).unwrap(), Renewal::Renewed(_)));
    assert_eq!(b.get(MIGRATED_ID).unwrap().identity, Some(named("Acme")));
    // Only in its own workspace.
    let mut b = book(vec![Profile { identity: Some(named("Acme")), state: State::SignInAgain, ..profile(MIGRATED_ID, "Robin", SITE, None, None) }], MIGRATED_ID);
    assert!(matches!(renew(&mut b, &store, MIGRATED_ID, Candidate::for_test(SITE, Some("robin"), "Other", TOKEN_A)).unwrap(), Renewal::OtherAccount(_)));
}

#[test]
fn a_check_with_the_profiles_own_token_records_its_identity_and_only_for_that_profile() {
    let mut b = book(vec![Profile { identity: None, workspace: None, named: false, ..profile(MIGRATED_ID, "mythicshot.com", "https://app.mythicshot.com", None, None) }, profile("pb", "B", "https://app.mythicshot.com", Some("b"), Some("B ws"))], "pb");
    let pb = b.get("pb").unwrap().clone();
    // The answer to a request made for the first profile, arriving while B is active.
    assert!(note_check(&mut b, MIGRATED_ID, "https://app.mythicshot.com", &ws("Robin", Some("w1"), Some("a1"))));
    let first = b.get(MIGRATED_ID).unwrap();
    assert_eq!((first.name.as_str(), first.identity.clone()), ("Robin · Cloud", Some(Identity { workspace: "id:w1".into(), account: Some("id:a1".into()) })));
    assert_eq!(b.get("pb"), Some(&pb), "the active profile is not touched");
    // An answer from another address than the profile's changes nothing.
    assert!(!note_check(&mut b, "pb", "https://other.example.com", &ws("X", Some("x"), None)));
    // A later answer without the account keeps the recorded one; another workspace drops it.
    assert!(!note_check(&mut b, MIGRATED_ID, "https://app.mythicshot.com", &ws("Robin", Some("w1"), None)));
    note_check(&mut b, MIGRATED_ID, "https://app.mythicshot.com", &ws("Robin", Some("w2"), None));
    assert_eq!(b.get(MIGRATED_ID).unwrap().identity, Some(Identity { workspace: "id:w2".into(), account: None }));
    // A name once given stays when the workspace is renamed.
    note_check(&mut b, MIGRATED_ID, "https://app.mythicshot.com", &ws("Robin & co", Some("w2"), None));
    assert_eq!(b.get(MIGRATED_ID).unwrap().name, "Robin · Cloud");
}

#[test]
fn todays_sites_renew_by_the_workspace_name_and_anything_else_is_another_account() {
    let store = FakeKeys::with(&[("profile-pc", OLD)]);
    let waiting = || book(vec![Profile { state: State::SignInAgain, ..profile("pc", "c", SITE, Some("customer"), Some("Acme")) }], "pc");
    // Another workspace name: another account, nothing stored.
    let mut b = waiting();
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("customer"), "Other", TOKEN_A)).unwrap(), Renewal::OtherAccount(_)));
    assert_eq!(store.at("profile-pc").as_deref(), Some(OLD));
    // The same workspace name but another account name: another account, nothing stored.
    let mut b = waiting();
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("someone"), "Acme", TOKEN_A)).unwrap(), Renewal::OtherAccount(_)));
    assert_eq!((b.get("pc").unwrap().state, store.at("profile-pc").as_deref()), (State::SignInAgain, Some(OLD)));
    // The same workspace and account name: renewed, and the name is kept for next time.
    let mut b = waiting();
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("customer"), "Acme", TOKEN_A)).unwrap(), Renewal::Renewed(_)));
    assert_eq!((b.get("pc").unwrap().identity.clone(), b.get("pc").unwrap().account.as_deref()), (Some(named("Acme")), Some("customer")));
    // A pasted token names no account: the workspace name decides.
    let store = FakeKeys::with(&[("profile-pc", OLD)]);
    let mut b = waiting();
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, None, "Acme", TOKEN_A)).unwrap(), Renewal::Renewed(_)));
    assert_eq!(b.get("pc").unwrap().account.as_deref(), Some("customer"), "a name once known is not forgotten");
    // A profile that knew no account name records the first one it gets.
    let store = FakeKeys::with(&[("profile-pc", OLD)]);
    let mut b = book(vec![Profile { state: State::SignInAgain, ..profile("pc", "c", SITE, None, Some("Acme")) }], "pc");
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("customer"), "Acme", TOKEN_A)).unwrap(), Renewal::Renewed(_)));
    assert_eq!(b.get("pc").unwrap().account.as_deref(), Some("customer"));
}

#[test]
fn a_site_that_starts_sending_ids_upgrades_a_name_based_identity_in_place() {
    // At the next check with its own token.
    let mut b = book(vec![profile("pa", "Acme", SITE, Some("robin"), Some("Acme")), profile("pb", "Acme too", SITE, Some("bo"), Some("Acme"))], "pa");
    assert!(note_check(&mut b, "pa", SITE, &ws("Acme", Some(WS_ID), Some("acc-robin"))));
    assert_eq!((b.get("pa").unwrap().identity.clone(), b.get("pa").unwrap().state), (Some(ided(WS_ID, "acc-robin")), State::Ready));
    // A later answer without ids (an older copy of the site) never downgrades it.
    assert!(!note_check(&mut b, "pa", SITE, &ws("Acme", None, None)));
    assert_eq!(b.get("pa").unwrap().identity, Some(ided(WS_ID, "acc-robin")));
    // A renewal against a name-based identity compares the workspace name of the same answer,
    // and records the ids on a match.
    let store = FakeKeys::with(&[("profile-pb", OLD)]);
    mark_refused(&mut b, "pb");
    assert!(matches!(renew(&mut b, &store, "pb", Candidate::with_ids(SITE, "Acme", WS_ID, "acc-bo", TOKEN_B)).unwrap(), Renewal::Renewed(_)));
    assert_eq!(b.get("pb").unwrap().identity, Some(ided(WS_ID, "acc-bo")));
    let mut c = b.clone();
    mark_refused(&mut c, "pb");
    let renamed = Profile { identity: Some(named("Old name")), ..c.get("pb").unwrap().clone() };
    c.list[1] = renamed;
    assert!(matches!(renew(&mut c, &store, "pb", Candidate::with_ids(SITE, "Acme", WS_ID, "acc-bo", TOKEN_B)).unwrap(), Renewal::OtherAccount(_)));
}

#[test]
fn two_profiles_that_turn_out_to_be_one_account_stay_two_and_keep_their_own_tours() {
    let mut b = book(vec![profile("pa", "A", SITE, None, Some("Acme")), profile("pb", "B", SITE, None, Some("Acme"))], "pa");
    note_check(&mut b, "pa", SITE, &ws("Acme", Some(WS_ID), Some("acc-1")));
    note_check(&mut b, "pb", SITE, &ws("Acme", Some(WS_ID), Some("acc-1")));
    assert_eq!(b.list.len(), 2, "no automatic merge");
    assert_eq!(b.get("pa").unwrap().identity, b.get("pb").unwrap().identity);
    // A recording of B's tour is still refused while A is active, by profile id.
    assert_eq!(owner_of(&b, "pb"), Owner::Other { id: "pb".into(), name: "B".into() });
    // A new sign-in into that account names the first of them.
    assert_eq!(find_same(&b, &Candidate::with_ids(SITE, "Acme", WS_ID, "acc-1", TOKEN_A)).map(|p| p.id.as_str()), Some("pa"));
}

#[test]
fn a_default_name_is_the_workspace_and_the_site() {
    assert_eq!(default_name("customer1", "https://app.mythicshot.com"), "customer1 · Cloud");
    assert_eq!(default_name("Acme", "https://www.acme.com/tours/"), "Acme · acme.com");
    assert_eq!(default_name("Sandbox", "http://localhost:3000"), "Sandbox · localhost:3000");
    assert_eq!(default_name("Me", "https://app.io"), "Me · app.io");
    assert_eq!(clean_name(&"x".repeat(100)).chars().count(), NAME_MAX);
    assert_eq!(clean_name(" a\u{202e}b\n "), "ab");
    assert_eq!(profile("p1", "n", "https://app.mythicshot.com", None, Some("robin's workspace")).detail(), "robin's workspace · Cloud");
    assert_eq!(profile("p1", "n", "http://localhost:3000", None, None).detail(), "localhost:3000");
}

// ---- 4. A token that stops working ----

#[test]
fn a_refused_profile_is_kept_until_a_sign_in_for_the_same_account_passes() {
    let store = FakeKeys::with(&[("profile-pc", OLD)]);
    let mut b = book(vec![Profile { identity: Some(ided(WS_ID, "acc-customer")), ..profile("pc", "customer1 test", "http://localhost:3000", Some("customer"), Some("customer1")) }], "pc");
    assert!(mark_refused(&mut b, "pc"));
    assert!(!mark_refused(&mut b, "pc"), "said once");
    assert_eq!(b.get("pc").unwrap().state, State::SignInAgain);
    // Nothing of it is handed out meanwhile.
    let pin = Pin { profile: Some("pc".into()), server: "http://localhost:3000".into() };
    assert_eq!(token_for(&b, &store, &pin).unwrap_err(), needs_sign_in("customer1 test"));
    // Another account, even in the same workspace: saved over nothing.
    let other = Candidate::with_ids("http://localhost:3000", "customer1", WS_ID, "acc-intruder", TOKEN_B);
    match renew(&mut b, &store, "pc", other).unwrap() {
        Renewal::OtherAccount(c) => assert_eq!(c.identity, ided(WS_ID, "acc-intruder")),
        Renewal::Renewed(_) => panic!("another account renewed the profile"),
    }
    // An answer without ids never matches ids by name.
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test("http://localhost:3000", Some("customer"), "customer1", TOKEN_B)).unwrap(), Renewal::OtherAccount(_)));
    assert_eq!((b.get("pc").unwrap().state, store.at("profile-pc").as_deref()), (State::SignInAgain, Some(OLD)));
    // Exactly the same identity: its new token is kept and the profile works again.
    let same = Candidate::with_ids("http://localhost:3000/", "customer1", WS_ID, "acc-customer", TOKEN_A);
    assert!(matches!(renew(&mut b, &store, "pc", same).unwrap(), Renewal::Renewed(_)));
    assert_eq!(b.get("pc").unwrap().state, State::Ready);
    assert_eq!(token_for(&b, &store, &pin).as_deref(), Ok(TOKEN_A));
}

#[test]
fn a_renewal_the_store_cannot_confirm_keeps_the_profile_waiting() {
    let store = FakeKeys { garble: true, ..FakeKeys::with(&[("profile-pc", OLD)]) };
    let mut b = book(vec![Profile { state: State::SignInAgain, ..profile("pc", "c", SITE, Some("a"), Some("Acme")) }], "pc");
    assert!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("a"), "Acme", TOKEN_A)).is_err());
    assert_eq!(b.get("pc").unwrap().state, State::SignInAgain);
}

#[test]
fn sign_out_removes_the_token_and_keeps_the_profile_waiting_for_a_sign_in() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A)]);
    let mut b = book(vec![profile("pa", "A", SITE, None, Some("Acme"))], "pa");
    sign_out(&mut b, &store, "pa").unwrap();
    assert!(store.entries.borrow().is_empty());
    assert_eq!((b.list.len(), b.get("pa").unwrap().state), (1, State::SignInAgain));
}

// ---- 1. A refusal belongs to the profile its token was looked up for ----

/// A and B, with A's token looked up and refused by the site.
fn refused_a() -> (Book, Live, impl Fn(&str) -> bool) {
    let b = book(vec![profile("pa", "A", SITE, Some("a"), Some("Acme")), profile("pb", "B", "http://localhost:3000", Some("b"), Some("Bee"))], "pa");
    let mut live = Live::default();
    let (generation, profile) = live.begin(&b);
    assert!(live.finish(generation, profile, Some("fp-a".into())));
    (b, live, |fp: &str| fp == "fp-a")
}

#[test]
fn a_refusal_of_one_profiles_token_never_lands_on_the_profile_switched_to() {
    let (mut b, mut live, refused) = refused_a();
    assert!(live.active_refused(&b, &refused));
    // The switch, and in the same frame the page asks whether the active profile is refused.
    b.switch("pb");
    live.begin(&b);
    assert!(!live.active_refused(&b, &refused));
    assert!(!live.attribute(&mut b, &refused));
    assert_eq!(b.get("pb").unwrap().state, State::Ready);
    // A lookup for A that ends after the switch is dropped, not taken for B's.
    let (mut b2, mut live2, refused2) = refused_a();
    let (old_generation, old_profile) = (live2.generation, Some("pa".to_string()));
    b2.switch("pb");
    let (generation, profile) = live2.begin(&b2);
    assert!(!live2.finish(old_generation, old_profile, Some("fp-a".into())));
    assert!(live2.finish(generation, profile, Some("fp-b".into())));
    assert!(!live2.attribute(&mut b2, &refused2));
    assert_eq!(b2.get("pb").unwrap().state, State::Ready);
}

#[test]
fn a_refusal_lands_on_its_own_profile_only() {
    let (mut b, live, refused) = refused_a();
    assert!(live.attribute(&mut b, &refused));
    assert_eq!((b.get("pa").unwrap().state, b.get("pb").unwrap().state), (State::SignInAgain, State::Ready));
}

#[test]
fn a_change_of_the_profiles_starts_a_new_lookup_that_inherits_no_refusal() {
    let (mut b, mut live, refused) = refused_a();
    // A is removed while its refused fingerprint is still the last one looked up: B becomes active.
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", TOKEN_B)]);
    remove(&mut b, &store, "pa").unwrap();
    live.begin(&b);
    assert!(!live.active_refused(&b, &refused));
    assert!(!live.attribute(&mut b, &refused));
    assert_eq!(b.get("pb").unwrap().state, State::Ready);
}

#[test]
fn a_renewed_profile_is_not_marked_again_by_its_old_tokens_refusal() {
    let (mut b, mut live, refused) = refused_a();
    assert!(live.attribute(&mut b, &refused));
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A)]);
    assert!(matches!(renew(&mut b, &store, "pa", Candidate::for_test(SITE, Some("a"), "Acme", TOKEN_B)).unwrap(), Renewal::Renewed(_)));
    // Before the new token is looked up, and after: the old refusal does not count.
    let (generation, profile) = live.begin(&b);
    assert!(!live.attribute(&mut b, &refused) && !live.active_refused(&b, &refused));
    live.finish(generation, profile, Some("fp-new".into()));
    assert!(!live.attribute(&mut b, &refused) && !live.active_refused(&b, &refused));
    assert_eq!(b.get("pa").unwrap().state, State::Ready);
}

// ---- 8. A change made on a copy, outside the lock ----

#[test]
fn a_change_made_on_a_copy_keeps_what_happened_meanwhile() {
    let before = book(vec![profile("pa", "A", SITE, None, Some("Acme")), profile("pb", "B", SITE, None, Some("Bee"))], "pa");
    // Meanwhile: a switch to B and a refusal of A.
    let mut current = before.clone();
    current.switch("pb");
    mark_refused(&mut current, "pa");
    // The change: B's sign-out on the copy.
    let mut new = before.clone();
    mark_refused(&mut new, "pb");
    let merged = merge(&before, &current, &new);
    assert_eq!(merged.active.as_deref(), Some("pb"));
    assert_eq!((merged.get("pa").unwrap().state, merged.get("pb").unwrap().state), (State::SignInAgain, State::SignInAgain));
    // A removal on the copy wins, and an active one that is gone is not brought back.
    let mut new = before.clone();
    new.list.retain(|p| p.id != "pb");
    new.active = Some("pa".into());
    let merged = merge(&before, &current, &new);
    assert_eq!(merged.list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["pa"]);
    assert_eq!(merged.active.as_deref(), Some("pa"));
}

// ---- 7. Removing a profile ----

#[test]
fn remove_deletes_only_that_profile_and_its_token_and_picks_another() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", TOKEN_B), ("profile-pc", OLD)]);
    let mut b = book(
        vec![
            Profile { state: State::SignInAgain, ..profile("pc", "C", SITE, None, None) },
            profile("pa", "A", SITE, None, None),
            profile("pb", "B", "http://localhost:3000", None, None),
        ],
        "pa",
    );
    remove(&mut b, &store, "pa").unwrap();
    assert_eq!(store.keys(), vec!["profile-pb".to_string(), "profile-pc".to_string()]);
    assert_eq!(b.active.as_deref(), Some("pb"), "one that can be used comes first");
    remove(&mut b, &store, "pc").unwrap();
    assert_eq!(b.active.as_deref(), Some("pb"), "removing another leaves the active one");
    remove(&mut b, &store, "pb").unwrap();
    assert_eq!((b.list.len(), b.active.as_deref()), (0, None), "no profile: as when not connected");
    assert!(store.entries.borrow().is_empty());
    assert!(store.log.borrow().iter().all(|l| l.starts_with("delete profile-")));
}

#[test]
fn removing_the_migrated_profile_takes_what_is_left_of_the_old_entry_too() {
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD)]);
    let mut b = book(vec![profile(MIGRATED_ID, "A", SITE, None, None)], MIGRATED_ID);
    b.legacy = Some(MIGRATED_ID.into());
    remove(&mut b, &store, MIGRATED_ID).unwrap();
    assert!(store.entries.borrow().is_empty());
}

#[test]
fn a_profile_whose_token_cannot_be_removed_is_kept() {
    let store = FakeKeys { refuse_delete: true, ..FakeKeys::with(&[("profile-pa", TOKEN_A)]) };
    let mut b = book(vec![profile("pa", "A", SITE, None, None)], "pa");
    assert!(remove(&mut b, &store, "pa").is_err());
    assert_eq!((b.list.len(), b.active.as_deref()), (1, Some("pa")));
}

// ---- 8. A token goes to its own profile's site only ----

#[test]
fn a_token_is_handed_out_only_for_its_own_profiles_address() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", TOKEN_B)]);
    let b = book(vec![profile("pa", "A", "https://a.example.com", None, None), profile("pb", "B", "https://b.example.com", None, None)], "pb");
    let pin = |id: &str, server: &str| Pin { profile: Some(id.into()), server: server.into() };
    assert_eq!(token_for(&b, &store, &pin("pa", "https://a.example.com/")).as_deref(), Ok(TOKEN_A));
    assert_eq!(token_for(&b, &store, &pin("pb", "https://b.example.com")).as_deref(), Ok(TOKEN_B));
    for (id, server) in [("pa", "https://b.example.com"), ("pb", "https://a.example.com"), ("pa", "http://a.example.com"), ("pa", ""), ("gone", "https://a.example.com")] {
        let e = token_for(&b, &store, &pin(id, server)).unwrap_err();
        assert!(!e.contains("dp_"), "{e}");
    }
    assert!(token_for(&b, &store, &Pin { profile: None, server: "https://a.example.com".into() }).is_err());
}

#[test]
fn the_test_hook_respects_a_profile_that_needs_a_new_sign_in() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A)]);
    let hook = "http://127.0.0.1:4000";
    let mut b = book(vec![profile("pa", "A", "https://a.example.com", None, None)], "pa");
    let pin = Pin { profile: Some("pa".into()), server: hook.into() };
    assert_eq!(token_for_hook(&b, &store, &pin, hook).as_deref(), Ok(TOKEN_A));
    assert!(token_for_hook(&b, &store, &Pin { server: "https://a.example.com".into(), ..pin.clone() }, hook).is_err(), "the hook's address only");
    mark_refused(&mut b, "pa");
    assert_eq!(token_for_hook(&b, &store, &pin, hook).unwrap_err(), needs_sign_in("A"));
}

#[test]
fn a_job_pinned_to_one_profile_sends_its_token_to_that_site_only_after_a_switch() {
    let site_a = me_stub(200, r#"{"workspace":"A"}"#);
    let site_b = me_stub(200, r#"{"workspace":"B"}"#);
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", TOKEN_B)]);
    let mut b = book(vec![profile("pa", "A", &site_a.base, None, None), profile("pb", "B", &site_b.base, None, None)], "pa");
    // The job starts on A …
    let pin = Pin { profile: b.active.clone(), server: b.active().unwrap().server.clone() };
    // … the user switches to B while it runs …
    assert!(b.switch("pb"));
    // … and the job's request still goes to A, with A's token.
    let token = token_for(&b, &store, &pin).unwrap();
    publish::workspace(&pin.server, &token).unwrap();
    assert_eq!(site_a.requests().iter().map(|r| r.auth.clone()).collect::<Vec<_>>(), vec![Some(format!("Bearer {TOKEN_A}"))]);
    assert!(site_b.requests().is_empty(), "B's site never sees A's token");
    // A pin that names A with B's address gets no token at all.
    let crossed = Pin { profile: Some("pa".into()), server: site_b.base.clone() };
    assert!(token_for(&b, &store, &crossed).is_err());
    assert!(site_b.requests().is_empty());
}

// ---- 6. Whose tour a recording belongs to ----

#[test]
fn a_recording_belongs_to_the_profile_it_was_uploaded_with_and_old_ones_to_the_first() {
    let mut b = book(vec![profile(MIGRATED_ID, "Robin · mythicshot.com", SITE, None, None), profile("pb", "Sandbox admin", "http://localhost:3000", None, None)], "pb");
    b.legacy = Some(MIGRATED_ID.into());
    assert_eq!(owner_of(&b, "pb"), Owner::Active);
    assert_eq!(owner_of(&b, MIGRATED_ID), Owner::Other { id: MIGRATED_ID.into(), name: "Robin · mythicshot.com".into() });
    assert_eq!(owner_of(&b, ""), Owner::Other { id: MIGRATED_ID.into(), name: "Robin · mythicshot.com".into() }, "linked before profiles");
    assert_eq!(owner_of(&b, "pgone"), Owner::Removed);
    let mut first = b.clone();
    first.switch(MIGRATED_ID);
    assert_eq!(owner_of(&first, ""), Owner::Active);
    assert_eq!(owner_of(&Book::default(), "pb"), Owner::NoProfile);
    // The first profile was removed: old recordings say so.
    let mut gone = b.clone();
    gone.list.retain(|p| p.id != MIGRATED_ID);
    assert_eq!(owner_of(&gone, ""), Owner::Removed);
}

#[test]
fn without_a_carried_over_connection_old_recordings_belong_to_nobody_yet() {
    let b = book(vec![profile("pb", "Sandbox admin", "http://localhost:3000", None, None)], "pb");
    assert_eq!(b.legacy, None);
    assert_eq!(owner_of(&b, ""), Owner::Unowned, "not \"removed\"");
    assert_eq!(owner_of(&Book::default(), ""), Owner::NoProfile);
}

#[test]
fn the_sentences_are_the_approved_ones() {
    assert_eq!(connected(Some("customer@mythicshot.test"), "customer1"), "Connected. Signed in as customer@mythicshot.test, workspace \"customer1\".");
    assert_eq!(exists("Robin · mythicshot.com"), "You already have a profile for this account: \"Robin · mythicshot.com\".");
    assert_eq!(needs_sign_in("customer1 test"), "\"customer1 test\" needs you to sign in again. Nothing can be uploaded with it until you do.");
    assert_eq!(other_profile("Sandbox admin"), "This recording belongs to a tour in \"Sandbox admin\". Switch to that profile to update it, or upload it here as a new tour.");
    assert_eq!(switch_to("Sandbox admin"), "Switch to Sandbox admin");
    assert_eq!(remove_question("Sandbox admin"), "Remove \"Sandbox admin\" from this computer? Your tours and account on the site are not touched.");
    assert_eq!(migrated("Robin · mythicshot.com"), "Your existing connection is now the profile \"Robin · mythicshot.com\".");
    assert_eq!(NOT_SAVED, format!("{NOT_SAVED_LEAD} {NOT_ACCEPTED}"));
}

// ---- 9. Ending a token at its site ----

const TOKEN_C: &str = "dp_cccccccccccccccccccccccccccccccccccccccc";

/// What a removal or renewal hands over to end: the profile, its site and the token, or nothing.
fn ending_of(e: &Option<Ending>) -> Option<(String, String, String, String)> {
    e.as_ref().map(|e| (e.id.clone(), e.name.clone(), e.server.clone(), e.token().to_string()))
}

#[test]
fn a_removal_hands_over_its_token_to_end_at_its_own_site_after_the_entry_went() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", TOKEN_B)]);
    let mut b = book(vec![profile("pa", "A", "https://Tours.Example.com/", None, None), profile("pb", "B", "http://localhost:3000", None, None)], "pa");
    let ending = remove(&mut b, &store, "pa").unwrap();
    assert_eq!(ending_of(&ending), Some(("pa".into(), "A".into(), SITE.into(), TOKEN_A.into())), "the profile's own address, as the address rule writes it");
    assert_eq!(store.keys(), vec!["profile-pb".to_string()], "removed locally as before");
    assert_eq!(b.list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["pb"]);
    // A profile without a token has nothing to end.
    let store = FakeKeys::default();
    let mut b = book(vec![profile("pa", "A", SITE, None, None)], "pa");
    assert!(remove(&mut b, &store, "pa").unwrap().is_none());
    assert!(b.list.is_empty());
}

#[test]
fn a_profile_waiting_for_a_sign_in_still_hands_over_its_token() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A)]);
    let mut b = book(vec![Profile { state: State::SignInAgain, ..profile("pa", "A", SITE, None, None) }], "pa");
    assert_eq!(ending_of(&remove(&mut b, &store, "pa").unwrap()).map(|e| e.3), Some(TOKEN_A.to_string()));
}

#[test]
fn a_removal_that_fails_hands_over_nothing() {
    let store = FakeKeys { refuse_delete: true, ..FakeKeys::with(&[("profile-pa", TOKEN_A)]) };
    let mut b = book(vec![profile("pa", "A", SITE, None, None)], "pa");
    assert!(remove(&mut b, &store, "pa").is_err());
    let store = FakeKeys { locked: true, ..FakeKeys::with(&[("profile-pa", TOKEN_A)]) };
    assert!(remove(&mut b, &store, "pa").is_err());
    assert_eq!(b.list.len(), 1);
}

#[test]
fn the_migrated_profiles_own_copy_in_the_old_entry_goes_with_it_and_only_then_is_the_token_ended() {
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD)]);
    let mut b = book(vec![profile(MIGRATED_ID, "A", SITE, None, None)], MIGRATED_ID);
    b.legacy = Some(MIGRATED_ID.into());
    assert_eq!(ending_of(&remove(&mut b, &store, MIGRATED_ID).unwrap()).map(|e| e.3), Some(OLD.to_string()));
    assert!(store.entries.borrow().is_empty(), "both entries went");
    // The old entry cannot be deleted: the profile still goes, the copy stays, nothing is ended.
    let store = FakeKeys { refuse_delete_of: Some(LEGACY_KEY.into()), ..FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD)]) };
    let mut b = book(vec![profile(MIGRATED_ID, "A", SITE, None, None)], MIGRATED_ID);
    b.legacy = Some(MIGRATED_ID.into());
    assert!(remove(&mut b, &store, MIGRATED_ID).unwrap().is_none());
    assert_eq!(store.keys(), vec![LEGACY_KEY.to_string()]);
    assert!(b.list.is_empty());
}

#[test]
fn a_token_the_old_entry_still_holds_is_never_ended() {
    // The old entry holds it while it is not the profile's own copy by the book.
    let store = FakeKeys::with(&[(LEGACY_KEY, TOKEN_A), ("profile-pa", TOKEN_A)]);
    let mut b = book(vec![profile("pa", "A", SITE, None, None)], "pa");
    assert!(remove(&mut b, &store, "pa").unwrap().is_none());
    assert_eq!(store.keys(), vec![LEGACY_KEY.to_string()]);
    // Another token in the old entry does not stop it.
    let store = FakeKeys::with(&[(LEGACY_KEY, TOKEN_B), (&first_key(), OLD)]);
    let mut b = book(vec![profile(MIGRATED_ID, "A", SITE, None, None)], MIGRATED_ID);
    b.legacy = Some(MIGRATED_ID.into());
    assert_eq!(ending_of(&remove(&mut b, &store, MIGRATED_ID).unwrap()).map(|e| e.3), Some(OLD.to_string()));
}

#[test]
fn a_token_a_twin_still_holds_after_a_join_is_never_ended() {
    // A join that wrote the token into the twin, and could not delete the first profile's entry.
    let first = Profile { identity: Some(ided(WS_ID, "acc-a")), ..profile(MIGRATED_ID, "first", SITE, None, Some("Acme")) };
    let twin = Profile { identity: Some(ided(WS_ID, "acc-a")), ..profile("pa", "A", SITE, None, Some("Acme")) };
    let store = FakeKeys::with(&[(&first_key(), TOKEN_A), ("profile-pa", TOKEN_A)]);
    let mut b = book(vec![first, twin], "pa");
    assert_eq!(twin_of(&b, MIGRATED_ID).as_deref(), Some("pa"));
    assert!(remove(&mut b, &store, MIGRATED_ID).unwrap().is_none());
    assert_eq!(store.at("profile-pa").as_deref(), Some(TOKEN_A), "the twin keeps its token");
    // The twin is removed later: nobody else holds it any more, so it is ended then.
    assert_eq!(ending_of(&remove(&mut b, &store, "pa").unwrap()).map(|e| e.3), Some(TOKEN_A.to_string()));
}

#[test]
fn a_token_any_other_profile_holds_byte_for_byte_is_never_ended() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", TOKEN_A), ("profile-pc", TOKEN_C)]);
    let mut b = book(vec![profile("pa", "A", SITE, None, None), profile("pb", "B", "http://localhost:3000", None, None), profile("pc", "C", SITE, None, None)], "pa");
    assert!(remove(&mut b, &store, "pa").unwrap().is_none());
    assert_eq!(store.at("profile-pb").as_deref(), Some(TOKEN_A));
    assert_eq!(ending_of(&remove(&mut b, &store, "pc").unwrap()).map(|e| e.3), Some(TOKEN_C.to_string()), "another token is no reason");
}

#[test]
fn an_entry_that_cannot_be_read_counts_as_holding_the_token() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", "not a token")]);
    let b = book(vec![profile("pa", "A", SITE, None, None), profile("pb", "B", SITE, None, None)], "pa");
    assert!(held_elsewhere(&b, &store, "pa", TOKEN_A));
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A), ("profile-pb", TOKEN_B)]);
    assert!(!held_elsewhere(&b, &store, "pa", TOKEN_A));
    assert!(held_elsewhere(&b, &store, "pa", TOKEN_B));
    assert!(!held_elsewhere(&b, &store, "pb", TOKEN_B), "its own entry does not count");
}

#[test]
fn a_renewal_hands_over_the_old_token_only_after_the_new_one_is_stored_and_confirmed() {
    let store = FakeKeys::with(&[("profile-pc", TOKEN_B)]);
    let mut b = book(vec![Profile { state: State::SignInAgain, ..profile("pc", "C", SITE, Some("customer"), Some("Acme")) }], "pc");
    let Renewal::Renewed(ending) = renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("customer"), "Acme", TOKEN_A)).unwrap() else { panic!("not renewed") };
    assert_eq!(ending_of(&ending), Some(("pc".into(), "C".into(), SITE.into(), TOKEN_B.into())), "the old token, for the profile's own site");
    assert_eq!(store.at("profile-pc").as_deref(), Some(TOKEN_A), "the new one is stored");
    assert_eq!(b.get("pc").unwrap().state, State::Ready);
}

#[test]
fn a_renewal_hands_over_nothing_when_the_old_token_stays_in_use() {
    let candidate = || Candidate::for_test(SITE, Some("customer"), "Acme", TOKEN_A);
    let pc = || profile("pc", "C", SITE, Some("customer"), Some("Acme"));
    // The same token again.
    let store = FakeKeys::with(&[("profile-pc", TOKEN_A)]);
    let mut b = book(vec![pc()], "pc");
    assert!(matches!(renew(&mut b, &store, "pc", candidate()).unwrap(), Renewal::Renewed(None)));
    // Another profile holds the old one.
    let store = FakeKeys::with(&[("profile-pc", TOKEN_B), ("profile-pd", TOKEN_B)]);
    let mut b = book(vec![pc(), profile("pd", "D", SITE, None, None)], "pc");
    assert!(matches!(renew(&mut b, &store, "pc", candidate()).unwrap(), Renewal::Renewed(None)));
    // No token was stored (signed out): nothing to end.
    let store = FakeKeys::default();
    let mut b = book(vec![pc()], "pc");
    assert!(matches!(renew(&mut b, &store, "pc", candidate()).unwrap(), Renewal::Renewed(None)));
}

#[test]
fn a_renewal_of_the_migrated_profile_takes_the_stale_old_entry_then_hands_over_the_old_token() {
    let candidate = || Candidate::for_test(SITE, Some("customer"), "Acme", TOKEN_A);
    let first = || {
        let mut b = book(vec![profile(MIGRATED_ID, "first", SITE, Some("customer"), Some("Acme"))], MIGRATED_ID);
        b.legacy = Some(MIGRATED_ID.into());
        b
    };
    // Before the cleanup, the old entry holds the old token: it goes, then the token is ended.
    let store = FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD)]);
    let mut b = first();
    let Renewal::Renewed(ending) = renew(&mut b, &store, MIGRATED_ID, candidate()).unwrap() else { panic!("not renewed") };
    assert_eq!(ending_of(&ending).map(|e| e.3), Some(OLD.to_string()));
    assert_eq!(store.keys(), vec![first_key()], "the stale copy went");
    assert_eq!(store.at(&first_key()).as_deref(), Some(TOKEN_A));
    // It cannot be deleted: it stays, and the token it holds is not ended.
    let store = FakeKeys { refuse_delete_of: Some(LEGACY_KEY.into()), ..FakeKeys::with(&[(LEGACY_KEY, OLD), (&first_key(), OLD)]) };
    let mut b = first();
    assert!(matches!(renew(&mut b, &store, MIGRATED_ID, candidate()).unwrap(), Renewal::Renewed(None)));
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some(OLD));
    // It cannot be read: left alone, nothing ended.
    let store = FakeKeys::with(&[(LEGACY_KEY, "not a token"), (&first_key(), OLD)]);
    let mut b = first();
    assert!(matches!(renew(&mut b, &store, MIGRATED_ID, candidate()).unwrap(), Renewal::Renewed(None)));
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some("not a token"));
    // Another token in it is left alone, and does not stop the end.
    let store = FakeKeys::with(&[(LEGACY_KEY, TOKEN_B), (&first_key(), OLD)]);
    let mut b = first();
    let Renewal::Renewed(ending) = renew(&mut b, &store, MIGRATED_ID, candidate()).unwrap() else { panic!("not renewed") };
    assert_eq!(ending_of(&ending).map(|e| e.3), Some(OLD.to_string()));
    assert_eq!(store.at(LEGACY_KEY).as_deref(), Some(TOKEN_B));
}

#[test]
fn a_renewal_that_is_not_stored_or_is_another_account_hands_over_nothing() {
    let pc = || profile("pc", "C", SITE, Some("customer"), Some("Acme"));
    // The store cannot take the new token, or keeps something else: the old one stays, unended.
    for store in [FakeKeys { refuse_write: Some("profile-pc".into()), ..FakeKeys::with(&[("profile-pc", TOKEN_B)]) }, FakeKeys { garble: true, ..FakeKeys::with(&[("profile-pc", TOKEN_B)]) }] {
        let mut b = book(vec![pc()], "pc");
        assert!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("customer"), "Acme", TOKEN_A)).is_err());
    }
    // Another account: nothing stored, nothing to end.
    let store = FakeKeys::with(&[("profile-pc", TOKEN_B)]);
    let mut b = book(vec![pc()], "pc");
    assert!(matches!(renew(&mut b, &store, "pc", Candidate::for_test(SITE, Some("customer"), "Other", TOKEN_A)).unwrap(), Renewal::OtherAccount(_)));
    assert_eq!(store.at("profile-pc").as_deref(), Some(TOKEN_B));
}

#[test]
fn an_ending_never_shows_its_token() {
    let store = FakeKeys::with(&[("profile-pa", TOKEN_A)]);
    let mut b = book(vec![profile("pa", "A", SITE, None, None)], "pa");
    let ending = remove(&mut b, &store, "pa").unwrap().unwrap();
    let shown = format!("{ending:?}");
    assert!(!shown.contains(TOKEN_A) && !shown.contains("aaaaaaaa"), "{shown}");
}

#[test]
fn what_a_removal_says_when_its_token_was_not_ended() {
    use crate::publish::ending::Outcome;
    assert_eq!(not_ended("Sandbox admin"), "Removed \"Sandbox admin\" from this computer. The site could not be reached, so this computer is still listed under Connections there until you remove it.");
    assert_eq!(removal_notice("A", &Outcome::Ended), None);
    assert_eq!(removal_notice("A", &Outcome::AlreadyEnded), None);
    assert_eq!(removal_notice("A", &Outcome::NotAConnection), None, "a setup token the site keeps on purpose: nothing is wrong");
    assert_eq!(removal_notice("A", &Outcome::SiteTooOld), Some(not_ended("A")));
    assert_eq!(removal_notice("A", &Outcome::NotReached("the server did not answer in time".into())), Some(not_ended("A")));
}

#[test]
fn the_log_line_after_a_renewal_names_the_site_and_never_the_token() {
    use crate::publish::ending::Outcome;
    let outcomes = [Outcome::Ended, Outcome::AlreadyEnded, Outcome::SiteTooOld, Outcome::NotReached("could not connect to the server".into()), Outcome::NotAConnection];
    let lines: Vec<String> = outcomes.iter().map(|o| renewal_log_line(SITE, o)).collect();
    for line in &lines {
        assert!(line.starts_with("Profiles: ") && line.contains("tours.example.com"), "{line}");
        assert!(!line.contains("dp_") && !line.contains("Bearer"), "{line}");
        assert!(!line.contains(".."), "{line}");
    }
    assert!(lines[3].contains("could not connect to the server"));
    assert_eq!(lines.iter().collect::<std::collections::BTreeSet<_>>().len(), 5, "each outcome its own line");
    assert!(lines[4].contains("keeps") && lines[4].contains("not a sign-in connection"), "{}", lines[4]);
}

// ---- 12. Publishing to the right account ----

#[test]
fn a_profile_is_renamed_only_to_a_name_that_is_one() {
    let mut b = book(vec![profile("pa", "Old name", SITE, None, Some("Acme"))], "pa");
    assert!(rename(&mut b, "pa", "  New name\u{202e} "));
    assert_eq!(b.get("pa").unwrap().name, "New name");
    assert!(!rename(&mut b, "pa", "New name"), "the same name is no change");
    assert!(!rename(&mut b, "pa", "   "), "an empty name keeps the old one");
    assert!(!rename(&mut b, "nobody", "X"));
    assert_eq!(b.get("pa").unwrap().name, "New name");
}

#[test]
fn a_switch_since_the_last_publish_of_the_session_is_said_once_there_is_more_than_one_profile() {
    let two = book(vec![profile("pa", "Cowfee Raid Tools · tours.example.com", SITE, Some("alex"), Some("Cowfee Raid Tools")), profile("pb", "billingtest · tours.example.com", SITE, Some("billingtest"), Some("billingtest"))], "pb");
    assert_eq!(switch_notice(&two, Some("pb"), Some("pa")).as_deref(), Some("Your last publish went to \"Cowfee Raid Tools · tours.example.com\". This one goes to \"billingtest · tours.example.com\"."));
    // The same profile, nothing published yet this session, or nothing selected: no line.
    assert_eq!(switch_notice(&two, Some("pb"), Some("pb")), None);
    assert_eq!(switch_notice(&two, Some("pb"), None), None);
    assert_eq!(switch_notice(&two, None, Some("pa")), None);
    // One profile only: nothing to mix up.
    let one = book(vec![profile("pb", "billingtest", SITE, None, Some("billingtest"))], "pb");
    assert_eq!(switch_notice(&one, Some("pb"), Some("pa")), None);
}

#[test]
fn two_accounts_on_the_same_site_address_are_told_apart_by_account_and_workspace() {
    let store = FakeKeys::default();
    let mut b = Book::default();
    let a = save_new(&mut b, &store, Candidate::for_test(SITE, Some("alex"), "Cowfee Raid Tools", TOKEN_A), "").unwrap();
    let c = save_new(&mut b, &store, Candidate::for_test(SITE, Some("billingtest"), "billingtest", TOKEN_B), "").unwrap();
    let (pa, pc) = (b.get(&a).unwrap().clone(), b.get(&c).unwrap().clone());
    assert_ne!(pa.name, pc.name);
    assert_ne!(pa.detail(), pc.detail());
    assert!(pc.detail().contains("billingtest") && pa.detail().contains("Cowfee Raid Tools"), "{} / {}", pa.detail(), pc.detail());
    // The same workspace name for two accounts at one address: the default names still differ,
    // by the account, and so do the lines under them.
    let mut b = Book::default();
    let x = save_new(&mut b, &store, Candidate::with_ids(SITE, "Shared", WS_ID, "acc-1", TOKEN_A), "").unwrap();
    let y = save_new(&mut b, &store, Candidate { account: Some("second".into()), ..Candidate::with_ids(SITE, "Shared", WS_ID, "acc-2", TOKEN_B) }, "").unwrap();
    let (px, py) = (b.get(&x).unwrap().clone(), b.get(&y).unwrap().clone());
    assert_ne!(px.name, py.name, "two profiles never share a default name");
    assert!(py.name.contains("second"), "{}", py.name);
    assert!(py.detail().contains("second"), "{}", py.detail());
    // A name the person typed is kept as typed, even when another profile has it.
    let z = save_new(&mut b, &store, Candidate { account: Some("third".into()), ..Candidate::with_ids(SITE, "Shared", WS_ID, "acc-3", TOKEN_A) }, &px.name).unwrap();
    assert_eq!(b.get(&z).unwrap().name, px.name);
}

// ---- 13. Mythicshot Cloud ----

#[test]
fn the_built_in_hosted_address_is_one_constant_and_only_it_is_cloud() {
    assert_eq!(CLOUD_SERVER, "https://app.mythicshot.com");
    assert_eq!(CLOUD_SERVERS, &[CLOUD_SERVER, "https://tours.mythicshot.com"], "the one list of the hosted addresses; new profiles use the first");
    for cloud in ["https://app.mythicshot.com", "https://app.mythicshot.com/", "https://APP.Mythicshot.com", "https://tours.mythicshot.com", "https://Tours.mythicshot.com/"] {
        assert!(is_cloud(cloud), "{cloud}");
    }
    for own in ["https://img.mythicshot.com", "https://tours.mythicshot.com.example.test", "https://app.mythicshot.com.example.test", "https://mythicshot.com", "https://app.mythicshot.com/demo", "http://localhost:3000", "", "not an address"] {
        assert!(!is_cloud(own), "{own}");
    }
}

#[test]
fn a_profile_on_the_hosted_address_is_labelled_cloud_and_a_self_hosted_one_keeps_its_address() {
    // Default names follow the same rule.
    assert_eq!(default_name("customer1", CLOUD_SERVER), "customer1 · Cloud");
    assert_eq!(default_name("Acme", "https://tours.acme.com"), "Acme · tours.acme.com");
    assert_eq!(profile("pc", "n", CLOUD_SERVER, None, Some("Robin")).detail(), "Robin · Cloud");
    assert_eq!(profile("pc", "n", CLOUD_SERVER, None, None).detail(), "Cloud");
    assert_eq!(profile("pc", "n", "https://tours.acme.com", Some("billing"), Some("Acme")).detail(), "billing · Acme · tours.acme.com");
    // The Workspace page's site row.
    assert_eq!(site_display(CLOUD_SERVER), "Mythicshot Cloud");
    assert_eq!(site_display("https://tours.example.com/demo/"), "tours.example.com/demo");
}

#[test]
fn a_saved_profile_on_the_hosted_address_shows_as_cloud_with_its_stored_data_and_name_untouched() {
    // As an earlier version saved it: a default name of that time, and a name the person typed.
    let old = Profile { named: true, ..profile("pa", "Robin · mythicshot.com", "https://app.mythicshot.com", None, Some("Robin")) };
    let typed = profile("pb", "My own name", "https://app.mythicshot.com/", None, Some("Robin"));
    let mut settings = Settings::default();
    book(vec![old.clone(), typed.clone()], "pa").write_to(&mut settings);
    let text = serde_json::to_string(&settings.profiles).unwrap();
    let back = Book::of(&settings);
    assert_eq!(back.list, vec![old.clone(), typed.clone()], "nothing stored is changed");
    assert!(!text.contains("Cloud"), "the label is never stored: {text}");
    assert_eq!((back.list[0].name.as_str(), back.list[0].detail()), ("Robin · mythicshot.com", "Robin · Cloud".to_string()));
    assert_eq!((back.list[1].name.as_str(), back.list[1].detail()), ("My own name", "Robin · Cloud".to_string()));
    // A check that passes names the workspace again and leaves a chosen name alone.
    let mut b = back.clone();
    note_check(&mut b, "pb", "https://app.mythicshot.com", &ws("Robin", None, None));
    assert_eq!(b.get("pb").unwrap().name, "My own name");
}

#[test]
fn a_profile_made_on_the_other_hosted_address_shows_as_cloud_without_a_migration() {
    // The owner's profile, as an earlier version saved it.
    let owner = profile("pa", "Cowfee Raid Tools · tours.mythicshot.com", "https://tours.mythicshot.com", Some("alex"), Some("Cowfee Raid Tools"));
    let mut settings = Settings::default();
    book(vec![owner.clone()], "pa").write_to(&mut settings);
    let back = Book::of(&settings);
    assert_eq!(back.list, vec![owner.clone()], "nothing stored is changed");
    assert_eq!(back.list[0].name, "Cowfee Raid Tools · tours.mythicshot.com", "the name it was saved with stays");
    assert_eq!(back.list[0].detail(), "alex · Cowfee Raid Tools · Cloud");
    assert_eq!(site_display("https://tours.mythicshot.com"), CLOUD);
    // A default name made there now reads Cloud too.
    assert_eq!(default_name("Cowfee Raid Tools", "https://tours.mythicshot.com"), "Cowfee Raid Tools · Cloud");
}

#[test]
fn the_same_account_on_both_hosted_addresses_is_two_profiles_told_apart_and_never_merged() {
    let store = FakeKeys::default();
    let mut b = book(vec![Profile { identity: Some(ided(WS_ID, "acc-alex")), ..profile("pa", "Cowfee Raid Tools · tours.mythicshot.com", "https://tours.mythicshot.com", Some("alex"), Some("Cowfee Raid Tools")) }], "pa");
    // The same account signs in on the address new profiles use: a profile of its own (a token
    // belongs to one address), never matched to the old one, and the old one is untouched.
    let c = Candidate { account: Some("alex".into()), ..Candidate::with_ids(CLOUD_SERVER, "Cowfee Raid Tools", WS_ID, "acc-alex", TOKEN_A) };
    assert!(find_same(&b, &c).is_none());
    let before = b.get("pa").unwrap().clone();
    let id = save_new(&mut b, &store, c, "").unwrap();
    assert_eq!(b.get("pa"), Some(&before));
    let (old, new) = (b.get("pa").unwrap(), b.get(&id).unwrap());
    assert_eq!(new.name, "Cowfee Raid Tools · Cloud");
    // Both say Cloud; the list tells them apart by the address the old one was made on.
    assert_eq!((old.detail(), new.detail()), ("alex · Cowfee Raid Tools · Cloud".to_string(), "alex · Cowfee Raid Tools · Cloud".to_string()));
    assert_eq!(details(&b), ["alex · Cowfee Raid Tools · Cloud (tours.mythicshot.com)", "alex · Cowfee Raid Tools · Cloud"]);
    // Alone, the old one is plain Cloud.
    b.list.retain(|p| p.id == "pa");
    assert_eq!(details(&b), ["alex · Cowfee Raid Tools · Cloud"]);
}

// ---- 14. Review fixes ----

#[test]
fn a_switch_made_while_a_change_ran_is_kept() {
    let before = book(vec![profile("pa", "A", SITE, None, None), profile("pb", "B", SITE, None, None)], "pa");
    // The user switched to B while a new profile was being saved on a copy.
    let mut current = before.clone();
    current.switch("pb");
    let store = FakeKeys::default();
    let mut new = before.clone();
    let id = save_new(&mut new, &store, Candidate::for_test(SITE, None, "C", TOKEN_A), "").unwrap();
    let merged = merge(&before, &current, &new);
    assert!(merged.get(&id).is_some(), "the new profile is kept");
    assert_eq!(merged.active.as_deref(), Some("pb"), "the switch made meanwhile wins");
    // Without a switch meanwhile, the change's own active profile stands.
    assert_eq!(merge(&before, &before, &new).active.as_deref(), Some(id.as_str()));
}

#[test]
fn a_long_workspace_name_is_shortened_and_the_site_stays_whole() {
    let long = "W".repeat(80);
    let cloud = default_name(&long, CLOUD_SERVER);
    assert!(cloud.ends_with(" · Cloud") && cloud.chars().count() <= NAME_MAX, "{cloud}");
    assert!(cloud.starts_with("WWWW"));
    let own = default_name(&long, "https://tours.example.com");
    assert!(own.ends_with(" · tours.example.com") && own.chars().count() <= NAME_MAX, "{own}");
    // Told apart by the account: the account and the site both stay whole.
    let store = FakeKeys::default();
    let mut b = Book::default();
    save_new(&mut b, &store, Candidate::with_ids(SITE, &long, WS_ID, "acc-1", TOKEN_A), "").unwrap();
    let id = save_new(&mut b, &store, Candidate { account: Some("second".into()), ..Candidate::with_ids(SITE, &long, WS_ID, "acc-2", TOKEN_B) }, "").unwrap();
    let name = b.get(&id).unwrap().name.clone();
    assert!(name.ends_with(" · tours.example.com (second)") && name.chars().count() <= NAME_MAX, "{name}");
    // A short name is as before.
    assert_eq!(default_name("Acme", CLOUD_SERVER), "Acme · Cloud");
}
