//! Monitor compositor capabilities on an independent, read-only connection.
//! GPUI alone owns the window surfaces and requests their blur regions.
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
    Capability, Event, ExtBackgroundEffectManagerV1,
};

/// Desktop blur alone cannot sample terminal cells below an in-window panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Effects {
    #[default]
    None,
    Desktop,
    Materials,
}

impl gpui::Global for Effects {}

struct Monitor {
    tx: async_channel::Sender<Effects>,
    name: u32,
    removed: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Monitor {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::GlobalRemove { name } = event
            && state.name == name
        {
            state.removed = true;
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Monitor {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Event::Capabilities { flags } = event {
            let supported = matches!(flags, WEnum::Value(bits) if bits.contains(Capability::Blur));
            let _ = state.tx.force_send(if supported {
                Effects::Desktop
            } else {
                Effects::None
            });
        }
    }
}

pub(crate) fn monitor(tx: async_channel::Sender<Effects>) {
    // A pre-opened WAYLAND_SOCKET belongs to the host's GPUI connection.
    if std::env::var_os("WAYLAND_SOCKET").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_none()
    {
        return;
    }
    let Ok(connection) = Connection::connect_to_env() else {
        return;
    };
    let Ok((globals, mut queue)) = registry_queue_init::<Monitor>(&connection) else {
        return;
    };
    let global = globals.contents().with_list(|list| {
        list.iter()
            .find(|g| g.interface == "meniscus_material_manager_v1")
            .or_else(|| {
                list.iter()
                    .find(|g| g.interface == "ext_background_effect_manager_v1")
            })
            .or_else(|| {
                list.iter()
                    .find(|g| g.interface == "org_kde_kwin_blur_manager")
            })
            .cloned()
    });
    let Some(global) = global else { return };
    let mut state = Monitor {
        tx,
        name: global.name,
        removed: false,
    };
    let _manager = if global.interface == "ext_background_effect_manager_v1" {
        let Ok(manager) =
            globals.bind::<ExtBackgroundEffectManagerV1, _, _>(&queue.handle(), 1..=1, ())
        else {
            return;
        };
        Some(manager)
    } else {
        let effects = if global.interface == "meniscus_material_manager_v1" {
            Effects::Materials
        } else {
            Effects::Desktop
        };
        let _ = state.tx.force_send(effects);
        None
    };
    while !state.removed && !state.tx.is_closed() && queue.blocking_dispatch(&mut state).is_ok() {}
    let _ = state.tx.force_send(Effects::None);
}
