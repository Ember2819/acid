//! A detached session gets one way back to its window. No polling and no
//! terminal output on the public desktop bus or menu bar.
use super::{Sender, Session};
use backend::session::automation::Status;
type Show = Sender<Sender<bool>>;

fn reopen(show: &Show) {
    let _ = show.try_send(async_channel::bounded(1).0);
}

pub(crate) struct Indicator {
    status: Status,
    item: platform::Item,
}
impl Indicator {
    pub fn new(session: &Session, name: String, status: Status) -> Self {
        Self {
            status,
            item: platform::Item::new(name, status, session.show.clone()),
        }
    }
    pub fn update(&mut self, status: Status) {
        if self.status != status {
            self.status = status;
            self.item.update(status);
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use ksni::TrayMethods;

    struct Tray {
        name: String,
        status: Status,
        show: Show,
    }
    impl ksni::Tray for Tray {
        fn id(&self) -> String {
            format!("acid-{}", std::process::id())
        }
        fn title(&self) -> String {
            format!("Acid · {} · {}", self.name, self.status.label())
        }
        fn icon_name(&self) -> String {
            "acid".into()
        }
        fn status(&self) -> ksni::Status {
            match self.status {
                Status::Blocked | Status::Failed => ksni::Status::NeedsAttention,
                _ => ksni::Status::Active,
            }
        }
        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.title(),
                ..Default::default()
            }
        }
        fn activate(&mut self, _: i32, _: i32) {
            reopen(&self.show);
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            vec![
                ksni::menu::StandardItem {
                    label: format!("Open {}", self.name),
                    activate: Box::new(|tray: &mut Self| reopen(&tray.show)),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }
    pub(super) struct Item(Sender<Status>);
    impl Item {
        pub fn new(name: String, status: Status, show: Show) -> Self {
            let (send, changes) = async_channel::bounded(1);
            smol::spawn(async move {
                let tray = Tray { name, status, show };
                let Ok(handle) = tray.spawn().await else {
                    return;
                };
                while let Ok(status) = changes.recv().await {
                    if handle.update(|tray| tray.status = status).await.is_none() {
                        break;
                    }
                }
                handle.shutdown().await;
            })
            .detach();
            Self(send)
        }
        pub fn update(&self, status: Status) {
            let _ = self.0.force_send(status);
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, sel};
    use objc2_app_kit::{NSStatusBar, NSStatusItem, NSVariableStatusItemLength};
    use objc2_foundation::{MainThreadMarker, NSObject, NSString};

    define_class!(
        // SAFETY: NSObject imposes no additional subclassing requirements.
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        #[ivars = Show]
        struct AcidStatusTarget;
        impl AcidStatusTarget {
            #[unsafe(method(openWorkspace))]
            fn open_workspace(&self) { reopen(self.ivars()); }
        }
    );
    pub(super) struct Item {
        name: String,
        item: Retained<NSStatusItem>,
        target: Retained<AcidStatusTarget>,
    }
    impl Item {
        pub fn new(name: String, status: Status, show: Show) -> Self {
            let mtm = MainThreadMarker::new().expect("AppKit UI thread");
            let item =
                NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            let target = AcidStatusTarget::alloc(mtm).set_ivars(show);
            // SAFETY: standard NSObject initializer, called once for the new target.
            let target: Retained<AcidStatusTarget> = unsafe { msg_send![super(target), init] };
            if let Some(button) = item.button(mtm) {
                // SAFETY: the target implements this zero-argument selector and
                // lives until the item has been removed from the status bar.
                unsafe {
                    button.setTarget(Some(&target));
                    button.setAction(Some(sel!(openWorkspace)));
                }
            }
            let result = Self { name, item, target };
            result.update(status);
            result
        }
        pub fn update(&self, status: Status) {
            if let Some(button) = self.item.button(self.target.mtm()) {
                let title = match status {
                    Status::Failed | Status::Blocked => "Acid !",
                    Status::Working => "Acid •",
                    Status::Reported | Status::Complete => "Acid ✓",
                    Status::Idle => "Acid",
                };
                button.setTitle(&NSString::from_str(title));
                button.setToolTip(Some(&NSString::from_str(&format!(
                    "{} · {}",
                    self.name,
                    status.label()
                ))));
            }
        }
    }
    impl Drop for Item {
        fn drop(&mut self) {
            NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
        }
    }
}
