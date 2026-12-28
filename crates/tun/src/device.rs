//! The kinds of interface behind a [`Tun`](crate::Tun), and calls that go to
//! whichever kind it is.
use rivulet_core::{
    buf::BufPool,
    packet::{OffloadCaps, Packet, Readiness},
};
use std::{io, sync::Arc, time::Duration};

/// Makes [`Device`] and [`Queue`] of the kinds this system has. Each kind is
/// a module of the crate with a `Device` and a `Queue` that have these
/// functions.
macro_rules! kinds {
    ($($(#[$system:meta])? $kind:ident: $module:ident,)*) => {
        /// An open interface.
        #[derive(Clone, Debug)]
        pub(crate) enum Device {
            $($(#[$system])? $kind(Arc<crate::$module::Device>),)*
        }

        /// One queue of a [`Device`].
        #[derive(Debug)]
        pub(crate) enum Queue {
            $($(#[$system])? $kind(crate::$module::Queue),)*
        }

        impl Device {
            pub(crate) fn name(&self) -> &str {
                match self { $($(#[$system])? Self::$kind(d) => d.name(),)* }
            }
            pub(crate) fn index(&self) -> u32 {
                match self { $($(#[$system])? Self::$kind(d) => d.index(),)* }
            }
            pub(crate) fn mtu(&self) -> usize {
                match self { $($(#[$system])? Self::$kind(d) => d.mtu(),)* }
            }
            pub(crate) fn offload(&self) -> OffloadCaps {
                match self { $($(#[$system])? Self::$kind(d) => d.offload(),)* }
            }
            pub(crate) fn headroom(&self) -> usize {
                match self { $($(#[$system])? Self::$kind(d) => d.headroom(),)* }
            }
            pub(crate) fn queue_count(&self) -> usize {
                match self { $($(#[$system])? Self::$kind(d) => d.queue_count(),)* }
            }
            pub(crate) fn queue(&self, index: usize, pool: BufPool) -> Option<Queue> {
                // A platform descriptor can be released between counting
                // the queues and acquiring this one.
                fn wrap<Q>(queue: impl Into<Option<Q>>, make: fn(Q) -> Queue) -> Option<Queue> {
                    queue.into().map(make)
                }
                match self {
                    $($(#[$system])? Self::$kind(d) => {
                        wrap(crate::$module::Queue::new(d.clone(), index, pool), Queue::$kind)
                    })*
                }
            }
        }

        impl Queue {
            pub(crate) fn index(&self) -> usize {
                match self { $($(#[$system])? Self::$kind(q) => q.index(),)* }
            }
            pub(crate) fn dropped(&self) -> u64 {
                match self { $($(#[$system])? Self::$kind(q) => q.dropped(),)* }
            }
            pub(crate) fn offload(&self) -> OffloadCaps {
                match self { $($(#[$system])? Self::$kind(q) => q.offload(),)* }
            }
            pub(crate) fn mtu(&self) -> usize {
                match self { $($(#[$system])? Self::$kind(q) => q.mtu(),)* }
            }
            pub(crate) fn try_recv(
                &mut self,
                out: &mut Vec<Packet>,
                max: usize,
            ) -> io::Result<usize> {
                match self { $($(#[$system])? Self::$kind(q) => q.try_recv(out, max),)* }
            }
            pub(crate) fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
                match self { $($(#[$system])? Self::$kind(q) => q.try_send(packets),)* }
            }
            pub(crate) fn readiness(&self) -> Readiness<'_> {
                match self { $($(#[$system])? Self::$kind(q) => q.readiness(),)* }
            }
            pub(crate) fn send_retry_after(&self) -> Option<Duration> {
                match self { $($(#[$system])? Self::$kind(q) => q.send_retry_after(),)* }
            }
        }
    };
}

kinds! {
    // Opened (or adopted) here.
    System: sys,
    // Opened by the platform ([`Tun::from_fd`](crate::Tun::from_fd)).
    #[cfg(unix)]
    Platform: fd,
    // An Apple utun interface opened by the platform
    // ([`Tun::from_utun_fd`](crate::Tun::from_utun_fd)).
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    PlatformUtun: apple_utun,
    // Moved by the platform's calls ([`Tun::from_flow`](crate::Tun::from_flow)).
    #[cfg(unix)]
    Flow: flow,
}
