//! What a helper may do, end to end over real connections on this machine:
//! the password's own list, pairing after the password, and running
//! commands as the system account at the sign in screen only when an
//! administrator's file says so.

use boundary_session::{
    Desktop, Event, Frame, HostOptions, Input, Session,
    permissions::{Permissions, SystemTools},
    unattended::{self, Access, Notice, SecretKey},
};
use std::{path::PathBuf, time::Duration};
use tokio::time::timeout;

struct Fake;
impl Desktop for Fake {
    fn capture(&mut self) -> anyhow::Result<Frame> {
        Ok(Frame {
            width: 2,
            height: 2,
            rgba: vec![200; 16],
        })
    }
    fn input(&mut self, _: Input) -> anyhow::Result<()> {
        Ok(())
    }
    fn release(&mut self) {}
}

/// As in `unattended.rs`: on Windows only when asked for, since listening
/// raises a firewall prompt for each new test build.
fn skipped() -> bool {
    cfg!(windows) && std::env::var_os("BOUNDARY_LAN_TESTS").is_none()
}
fn local() -> HostOptions {
    HostOptions {
        relay: false,
        relay_url: None,
        bind_ip: None,
    }
}
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "boundary-permissions-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
async fn outcome(mut session: Session) -> Result<bool, String> {
    loop {
        match session.events.recv().await {
            Some(Event::Connected { control, .. }) => return Ok(control),
            Some(Event::Finished(Err(error))) => return Err(format!("{error:#}")),
            Some(Event::Finished(Ok(()))) | None => return Err("ended without a word".into()),
            _ => {}
        }
    }
}
async fn ready(listener: &mut unattended::Listener) -> iroh::EndpointAddr {
    loop {
        match listener.notices.recv().await {
            Some(Notice::Ready { address, .. }) => return address,
            Some(Notice::Finished(result)) => panic!("listener ended: {result:?}"),
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_with_the_password_is_paired_with_the_list_and_comes_back_without_it() {
    if skipped() {
        return;
    }
    timeout(Duration::from_secs(60), async {
        let dir = scratch("password");
        let machine = unattended::load_or_create_key(&dir.join("machine.key")).unwrap();
        let helper = SecretKey::generate();
        let id = helper.public().to_string();
        let access_path = dir.join("access.json");
        let mut access = Access {
            enabled: true,
            ..Access::default()
        };
        access.set_password(Some("correct horse battery")).unwrap();
        let mut list = Permissions::password_default();
        list.sound = false;
        list.tools = true;
        access.password_permissions = Some(list);
        access.save(&access_path).unwrap();

        let mut listener =
            unattended::listen(local(), machine, access_path.clone(), || Ok(Box::new(Fake)));
        let address = ready(&mut listener).await;

        let first = tokio::spawn(outcome(unattended::connect_to_with_tools(
            Ok(address.clone()),
            "Sam".into(),
            Some("correct horse battery".into()),
            helper.clone(),
            local(),
        )));
        let mut paired = false;
        let held = loop {
            match listener.notices.recv().await {
                Some(Notice::Paired {
                    peer, permissions, ..
                }) => {
                    assert_eq!(peer, id);
                    assert_eq!(permissions, list);
                    paired = true;
                }
                Some(Notice::Connected {
                    session,
                    by_password,
                    permissions,
                    ..
                }) => {
                    assert!(by_password);
                    // Exactly what was ticked: tools in, sound out.
                    assert!(session.tools_allowed());
                    assert!(!session.sound_allowed());
                    assert!(permissions.tools && !permissions.sound);
                    break session;
                }
                Some(Notice::Ask { .. }) => panic!("a helper with the password was asked"),
                _ => {}
            }
        };
        assert!(paired, "paired before it was let in");
        assert_eq!(first.await.unwrap(), Ok(true));
        drop(held);

        // Saved, with the list and where it came from.
        let saved = Access::load(&access_path).unwrap();
        let entry = saved.helpers.iter().find(|h| h.id == id).expect("paired");
        assert!(entry.by_password && entry.tools && !entry.sound && !entry.system_tools);

        // Back without the password.
        let again = tokio::spawn(outcome(unattended::connect_to(
            Ok(address),
            "Sam".into(),
            None,
            helper,
            local(),
        )));
        loop {
            match listener.notices.recv().await {
                Some(Notice::Connected { by_password, .. }) => {
                    assert!(!by_password);
                    break;
                }
                Some(Notice::Ask { .. }) => panic!("a paired helper was asked"),
                _ => {}
            }
        }
        assert_eq!(again.await.unwrap(), Ok(true));
    })
    .await
    .expect("timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_system_account_runs_tools_at_the_sign_in_screen_only_with_the_administrators_file() {
    if skipped() {
        return;
    }
    timeout(Duration::from_secs(60), async {
        let dir = scratch("system");
        let machine = unattended::load_or_create_key(&dir.join("machine.key")).unwrap();
        let friend = SecretKey::generate();
        let id = friend.public().to_string();
        let barred = SecretKey::generate();
        let access_path = dir.join("access.json");
        let mut access = Access {
            enabled: true,
            ..Access::default()
        };
        access.computer.system_tools = true;
        let mut all = Permissions::select_all();
        all.system_tools = true;
        access.pair(&id, "Friend", all, false).unwrap();
        // The person's own file says yes; that alone is not enough.
        access.set_helper(&id, all);
        let mut no_lock_screen = Permissions::select_all();
        no_lock_screen.secure_desktop = false;
        access
            .pair(
                &barred.public().to_string(),
                "Barred",
                no_lock_screen,
                false,
            )
            .unwrap();
        access.save(&access_path).unwrap();
        let admin_file = dir.join(SystemTools::FILE);

        let mut listener = unattended::listen_at_login_with_system_tools(
            local(),
            machine,
            access_path,
            admin_file.clone(),
            || Ok(Box::new(Fake)),
        );
        let address = ready(&mut listener).await;

        let tools_with = |granted: bool| {
            let address = address.clone();
            let friend = friend.clone();
            let admin_file = admin_file.clone();
            async move {
                let mut file = SystemTools::default();
                file.set(Some(&friend.public().to_string()), granted);
                std::fs::write(&admin_file, serde_json::to_vec(&file).unwrap()).unwrap();
                tokio::spawn(outcome(unattended::connect_to_with_tools(
                    Ok(address),
                    "Friend".into(),
                    None,
                    friend,
                    local(),
                )))
            }
        };

        // No administrator's grant: tools wait for somebody to sign in.
        let visit = tools_with(false).await;
        let held = loop {
            if let Some(Notice::Connected { session, .. }) = listener.notices.recv().await {
                break session;
            }
        };
        assert!(!held.tools_allowed());
        assert_eq!(visit.await.unwrap(), Ok(true));
        drop(held);

        // With it: tools run, as the system account would.
        let visit = tools_with(true).await;
        let held = loop {
            if let Some(Notice::Connected {
                session,
                permissions,
                ..
            }) = listener.notices.recv().await
            {
                assert!(permissions.system_tools);
                break session;
            }
        };
        assert!(held.tools_allowed());
        assert!(!held.clipboard_read_allowed(), "never the clipboard there");
        assert_eq!(visit.await.unwrap(), Ok(true));
        drop(held);

        // A helper not allowed at the lock screen is turned away there.
        let refused = tokio::spawn(outcome(unattended::connect_to(
            Ok(address),
            "Barred".into(),
            None,
            barred,
            local(),
        )));
        loop {
            match listener.notices.recv().await {
                Some(Notice::Refused { name, .. }) if name == "Barred" => break,
                Some(Notice::Connected { .. }) => panic!("let in at the lock screen"),
                _ => {}
            }
        }
        assert!(refused.await.unwrap().is_err());
    })
    .await
    .expect("timed out");
}
