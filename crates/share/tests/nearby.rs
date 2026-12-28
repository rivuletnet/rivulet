//! Two devices on this machine, which find each other as they would on a
//! network, or where the test says so.
use rivulet_share::nearby::{Command, Device, Event, Finder, Miss, Nearby, Sight, Trouble};
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant},
};

const SOON: Duration = Duration::from_secs(10);

/// Tells the other device where this one is.
#[derive(Default)]
struct Introduce(Mutex<Option<(u16, HashMap<String, String>)>>);

impl Finder for Introduce {
    fn show(&self, port: u16, txt: HashMap<String, String>) {
        *self.0.lock().unwrap() = Some((port, txt));
    }
    fn hide(&self) {
        *self.0.lock().unwrap() = None;
    }
    fn look(&self) {}
    fn rest(&self) {}
    fn protect(&self, _: i64) {}
}

struct Phone {
    nearby: Nearby,
    events: Receiver<Event>,
    finder: Arc<Introduce>,
}

impl Phone {
    fn new(name: &str) -> Self {
        let finder = Arc::<Introduce>::default();
        let (tell, events) = channel();
        let tell = Mutex::new(tell);
        Self {
            nearby: Nearby::start(
                name,
                Arc::new(move |event| drop(tell.lock().unwrap().send(event))),
                Some(finder.clone()),
            )
            .unwrap(),
            events,
            finder,
        }
    }

    fn next(&self) -> Event {
        self.events.recv_timeout(SOON).expect("something happens")
    }

    /// Has `self` see `other`.
    fn meet(&self, other: &Self) -> Device {
        self.nearby.command(Command::Look);
        other.nearby.command(Command::Show);
        let start = Instant::now();
        let (port, txt) = loop {
            if let Some(shown) = other.finder.0.lock().unwrap().clone() {
                break shown;
            }
            assert!(start.elapsed() < SOON);
            std::thread::sleep(Duration::from_millis(5));
        };
        self.nearby.saw(Sight {
            instance: "other".into(),
            // Nothing listens on the first.
            addresses: vec![
                (Ipv4Addr::LOCALHOST, 1).into(),
                (Ipv4Addr::LOCALHOST, port).into(),
            ],
            txt,
        });
        let Event::Devices { mut devices } = self.next() else {
            panic!("a device is seen");
        };
        devices.pop().unwrap()
    }

    fn send(&self, to: &Device) {
        self.nearby.command(Command::Send {
            to: to.id.clone(),
            name: "日常".into(),
            text: "{\"nodes\": []}".into(),
        });
    }

    fn answer(&self, offer: &str, accept: bool) {
        self.nearby.command(Command::Answer {
            offer: offer.into(),
            accept,
        });
    }

    /// Waits for an offer: which, and its digits.
    fn offered(&self) -> (String, String) {
        match self.next() {
            Event::Offered { offer, digits, .. } => (offer, digits),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn what_is_accepted_arrives() {
    let (a, b) = (Phone::new("iPhone"), Phone::new("Pixel\u{202e}\n"));
    let device = a.meet(&b);
    assert_eq!(device.name, "Pixel");
    a.send(&device);
    let Event::Offered {
        offer,
        device,
        name,
        digits,
        ..
    } = b.next()
    else {
        panic!("an offer");
    };
    assert_eq!((device.as_str(), name.as_str()), ("iPhone", "日常"));
    assert_eq!(a.next(), Event::Waiting { digits });
    b.answer(&offer, true);
    assert_eq!(
        b.next(),
        Event::Received {
            offer,
            name: "日常".into(),
            text: "{\"nodes\": []}".into(),
        }
    );
    assert_eq!(a.next(), Event::Sent);
}

#[test]
fn who_was_declined_does_not_ask_again_at_once() {
    let (a, b) = (Phone::new("a"), Phone::new("b"));
    let device = a.meet(&b);
    a.send(&device);
    let (offer, _) = b.offered();
    b.answer(&offer, false);
    assert!(matches!(a.next(), Event::Waiting { .. }));
    assert_eq!(a.next(), Event::Declined);
    a.send(&device);
    assert_eq!(a.next(), Event::Declined);
    assert!(b.events.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn an_offer_taken_back_leaves_the_screen_free() {
    let (a, b, c) = (Phone::new("a"), Phone::new("b"), Phone::new("c"));
    let device = a.meet(&b);
    let again = c.meet(&b);
    a.send(&device);
    let (offer, _) = b.offered();
    c.send(&again);
    assert_eq!(c.next(), Event::Failed { why: Miss::Busy });
    assert!(matches!(a.next(), Event::Waiting { .. }));
    a.nearby.command(Command::Cancel);
    assert_eq!(b.next(), Event::Withdrawn { offer });
    c.send(&again);
    b.offered();
}

#[test]
fn a_hidden_device_is_out_of_reach() {
    let (a, b) = (Phone::new("a"), Phone::new("b"));
    let device = a.meet(&b);
    a.send(&device);
    let (offer, _) = b.offered();
    assert!(matches!(a.next(), Event::Waiting { .. }));
    b.nearby.command(Command::Hide);
    assert_eq!(b.next(), Event::Withdrawn { offer });
    assert_eq!(a.next(), Event::Failed { why: Miss::Lost });
    a.send(&device);
    let why = Miss::Unreachable;
    assert_eq!(a.next(), Event::Failed { why });
    a.nearby.lost("other".into());
    assert_eq!(a.next(), Event::Devices { devices: vec![] });
    a.send(&device);
    assert_eq!(a.next(), Event::Failed { why });
}

#[test]
fn trouble_of_the_finder_is_told() {
    let a = Phone::new("a");
    for trouble in [Some(Trouble::Denied), None] {
        a.nearby.trouble(trouble);
        assert_eq!(a.next(), Event::Trouble { trouble });
    }
}

/// With the system's own way to find devices. Ignored where checks run: it
/// takes a network with multicast, and shows this machine on it.
#[test]
#[ignore = "announces on the local network"]
fn devices_find_each_other() {
    let start = |name: &str| {
        let (tell, events) = channel();
        let tell = Mutex::new(tell);
        let listener = Arc::new(move |event| drop(tell.lock().unwrap().send(event)));
        (Nearby::start(name, listener, None).unwrap(), events)
    };
    let (a, seen) = start("测试 甲");
    let (b, offers) = start("测试 乙");
    a.command(Command::Look);
    b.command(Command::Show);
    let device = |events: &Receiver<Event>, there: bool| {
        let start = Instant::now();
        while start.elapsed() < SOON {
            match events.recv_timeout(SOON).expect("it is seen") {
                Event::Devices { devices } => {
                    let device = devices.into_iter().find(|device| device.name == "测试 乙");
                    if device.is_some() == there {
                        return device;
                    }
                }
                Event::Trouble { trouble: None } | Event::Waiting { .. } | Event::Sent => {}
                other => panic!("{other:?}"),
            }
        }
        panic!("not in time")
    };
    let found = device(&seen, true).unwrap();
    a.command(Command::Send {
        to: found.id,
        name: "x".into(),
        text: "{}".into(),
    });
    let offer = loop {
        match offers.recv_timeout(SOON).unwrap() {
            Event::Offered { offer, .. } => break offer,
            Event::Trouble { trouble: None } => {}
            other => panic!("{other:?}"),
        }
    };
    b.command(Command::Answer {
        offer,
        accept: true,
    });
    assert!(matches!(
        offers.recv_timeout(SOON).unwrap(),
        Event::Received { .. }
    ));
    drop(b);
    device(&seen, false);
}
