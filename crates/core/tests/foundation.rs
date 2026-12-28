use proptest::prelude::*;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{Buf, BufPool, PoolStats},
    compat,
    tag::Tag,
};
use std::{
    collections::VecDeque,
    pin::Pin,
    task::{Context, Poll, Waker},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

proptest! {
    #[test]
    fn tag_contract(s in ".{0,70}") {
        prop_assert_eq!(Tag::new(&s).is_ok(),!s.is_empty() && s.len()<=64 && !s.chars().any(char::is_control));
    }
    #[test]
    fn gathered_pieces_keep_their_order(sizes in prop::collection::vec(1usize..3000,0..200)) {
        let pool=BufPool::new(16 << 20);
        let mut queue=VecDeque::new();
        let mut sent=Vec::new();
        for (n,size) in sizes.into_iter().enumerate() {
            let mut received=pool.allocate(0,16 << 10,0);
            received.append(&vec![n as u8;size]);
            sent.extend_from_slice(received.as_slice());
            Buf::gather(&mut queue,received,&pool);
        }
        let held:usize=queue.iter().map(Buf::storage_len).sum();
        let got:Vec<u8>=queue.iter().flat_map(|buf|buf.as_slice().iter().copied()).collect();
        prop_assert!(held<=(32 << 10)+16*sent.len(),"{held} for {}",sent.len());
        prop_assert_eq!(got,sent);
    }
    #[test]
    fn disjoint_splits(data in prop::collection::vec(any::<u8>(),0..120), point in any::<usize>()) {
        let pool=BufPool::new(256);
        let mut buf=pool.allocate(2,data.len(),1);
        let base=buf.as_slice().as_ptr();
        prop_assert!(buf.append(&data)); prop_assert_eq!(base,buf.as_slice().as_ptr());
        prop_assert!(buf.prepend(&[1,2])); prop_assert_eq!(base,buf.as_slice().as_ptr().wrapping_add(2));
        buf.advance(2);
        let n=point%(data.len()+1);
        let prefix=buf.split_to(n);
        prop_assert_eq!(prefix.as_slice(),&data[..n]);
        prop_assert_eq!(buf.as_slice(),&data[n..]);
        prop_assert_eq!(prefix.as_slice().as_ptr(),base);
        prop_assert_eq!(buf.as_slice().as_ptr(),base.wrapping_add(n));
        drop(prefix); drop(buf);
        prop_assert_eq!(pool.stats().used,0);
    }
    #[test]
    fn frozen_views_share_bytes_and_release_last(
        data in prop::collection::vec(any::<u8>(),1..120),
        a in any::<usize>(), b in any::<usize>(), split in any::<bool>(),
    ) {
        let pool=BufPool::new(512);
        let mut buf=pool.allocate(4,data.len(),2);
        buf.append(&data);
        let base=buf.as_slice().as_ptr();
        let frozen=if split {
            // A split-off view must keep the slab leased until its own last reference.
            let n=a%(data.len()+1);
            let head=buf.split_to(n);
            let tail=buf.freeze();
            prop_assert_eq!(tail.as_slice(),&data[n..]);
            drop(tail);
            prop_assert!(pool.stats().used>0);
            head.freeze()
        } else { buf.freeze() };
        let len=frozen.len();
        let (from,to)={ let x=a%(len+1); let y=b%(len+1); (x.min(y),x.max(y)) };
        let view=frozen.slice(from..to);
        prop_assert_eq!(view.as_slice(),&data[from..to]);
        prop_assert_eq!(frozen.as_slice().as_ptr(),base);
        let mut rest=frozen.clone();
        drop(frozen);
        let head=rest.split_to(from);
        prop_assert_eq!(&*head,&data[..from]);
        prop_assert_eq!(&*rest,&data[from..len]);
        drop(head); drop(rest);
        prop_assert!(pool.stats().used>0);
        drop(view);
        prop_assert_eq!(pool.stats().used,0);
    }
}
#[test]
fn addresses_and_names() {
    assert!(Tag::new(&"🚀".repeat(16)).is_ok());
    assert!(Tag::new(&"🚀".repeat(17)).is_err());
    assert!(Tag::new("🚀 节点选择").is_ok());
    assert!(Tag::new("a\nb").is_err());
    let max = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61)
    );
    assert!(DomainName::new(&max).is_ok());
    for bad in [
        "",
        ".",
        "a..b",
        "a..",
        "中",
        "a-",
        "-x",
        "a_b-",
        "a.b c",
        &"a".repeat(64),
        &format!("{max}e"),
    ] {
        assert!(DomainName::new(bad).is_err());
    }
    // RFC 2181 permits underscores, as in service labels.
    assert_eq!(
        DomainName::new("_DMARC.Example.com").unwrap().as_str(),
        "_dmarc.example.com"
    );
    assert!(DomainName::new("_443._tcp.example.com").is_ok());
    let domain = DomainName::new("EXAMPLE.com.").unwrap();
    assert_eq!(domain.as_str(), "example.com");
    assert_ne!(
        Target::Domain(domain, 0),
        Target::Socket("[::1]:65535".parse().unwrap())
    );
}
#[test]
fn pool_accounts_once_and_reuses_after_last_view() {
    let pool = BufPool::new(16);
    let mut b = pool.allocate(0, 15, 0);
    b.append(&[1; 15]);
    let ptr = b.as_slice().as_ptr();
    let mut prefix = b.split_to(10);
    let mid = prefix.split_to(3);
    assert_eq!(b.storage_len(), 16);
    assert_eq!(mid.storage_len(), 16);
    let overflow = pool.allocate(0, 8, 0);
    drop(b);
    drop(prefix);
    assert_eq!(pool.stats(), PoolStats { used: 16, idle: 0 });
    drop(mid);
    drop(overflow);
    assert_eq!(pool.stats(), PoolStats { used: 0, idle: 16 });
    assert_eq!(pool.allocate(0, 16, 0).as_slice().as_ptr(), ptr);
}
#[test]
fn overflow_counts_until_its_last_view_is_gone() {
    let pool = BufPool::new(16);
    let _pooled = pool.allocate(0, 16, 0);
    let mut overflow = pool.allocate(0, 10, 0);
    assert_eq!(pool.heap_bytes(), 10);
    overflow.append(&[1; 10]);
    let prefix = overflow.split_to(4);
    assert_eq!(overflow.storage_len(), 10);
    assert_eq!(prefix.storage_len(), 10);
    let frozen = prefix.freeze();
    drop(overflow);
    assert_eq!(pool.heap_bytes(), 10);
    drop(frozen);
    assert_eq!(pool.heap_bytes(), 0);
    assert_eq!(pool.stats(), PoolStats { used: 16, idle: 0 });
}
#[test]
fn large_blocks_returned_on_another_worker_are_reused_before_allocating() {
    for (size, idle) in [(64 << 10, 256 << 10), (8 << 10, 16 << 10)] {
        let pool = BufPool::with_limits(256 << 10, idle);
        let block = pool.allocate(0, size, 0);
        std::thread::scope(|scope| scope.spawn(move || drop(block)).join().unwrap());
        let _reused = pool.allocate(0, size, 0);
        assert_eq!(
            pool.stats(),
            PoolStats {
                used: size,
                idle: 0
            }
        );
    }
}

#[test]
fn workers_share_the_idle_limit_and_leave_room_for_different_block_sizes() {
    let pool = BufPool::with_limits(32, 8);
    let burst: Vec<_> = (0..4).map(|_| pool.allocate(0, 8, 0)).collect();
    assert_eq!(pool.stats(), PoolStats { used: 32, idle: 0 });
    let barrier = std::sync::Barrier::new(burst.len());
    std::thread::scope(|scope| {
        for block in burst {
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                drop(block);
            });
        }
    });
    assert_eq!(pool.stats(), PoolStats { used: 0, idle: 8 });
    assert!(pool.try_allocate(0, 16, 0).is_some());
    assert_eq!(pool.heap_bytes(), 0);
}
#[test]
fn workers_share_the_budget_and_reuse_blocks_returned_on_other_threads() {
    const LIMIT: usize = 16 << 20;
    const BLOCK: usize = 256 << 10;
    let pool = BufPool::new(LIMIT);
    let barrier = std::sync::Barrier::new(8);
    let held = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let (pool, barrier) = (&pool, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    (0..16)
                        .filter_map(|_| pool.try_allocate(0, BLOCK, 0))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(held.len(), LIMIT / BLOCK);
    assert_eq!(
        pool.stats(),
        PoolStats {
            used: LIMIT,
            idle: 0
        }
    );
    assert!(pool.try_allocate(0, 1, 0).is_none());
    let overflow = pool.allocate(0, 3, 0);
    assert_eq!(pool.heap_bytes(), 3);
    drop(overflow);

    // Free on a different worker. Its matching slabs remain eligible
    // even when there is room for no new blocks.
    std::thread::scope(|scope| scope.spawn(move || drop(held)).join().unwrap());
    assert_eq!(
        pool.stats(),
        PoolStats {
            used: 0,
            idle: LIMIT
        }
    );
    assert!(pool.try_allocate(0, 1, 0).is_none());
    let reused = pool.try_allocate(0, BLOCK, 0).unwrap();
    assert_eq!(pool.shrink(0), LIMIT - BLOCK);
    assert_eq!(
        pool.stats(),
        PoolStats {
            used: BLOCK,
            idle: 0
        }
    );
    drop(reused);
    assert_eq!(pool.heap_bytes(), 0);
}
#[test]
fn trim_frees_only_what_stayed_idle_since_the_last_trim() {
    let pool = BufPool::new(1 << 20);
    // A burst of eight 64-byte blocks, all back in the pool.
    let burst: Vec<_> = (0..8).map(|_| pool.allocate(0, 64, 0)).collect();
    drop(burst);
    assert_eq!(pool.stats(), PoolStats { used: 0, idle: 512 });
    // The first trim only starts the interval: before it, the burst took
    // every block.
    assert_eq!(pool.trim(0), 0);
    // Traffic goes on with two blocks at a time; six were never needed.
    for _ in 0..3 {
        let pair = (pool.allocate(0, 64, 0), pool.allocate(0, 64, 0));
        drop(pair);
    }
    assert_eq!(pool.trim(64), 320);
    assert_eq!(pool.stats(), PoolStats { used: 0, idle: 192 });
    // Nothing taken since: everything above the floor goes.
    assert_eq!(pool.trim(64), 128);
    assert_eq!(pool.stats(), PoolStats { used: 0, idle: 64 });
    // Freed blocks give their room in the limit back.
    let held: Vec<_> = (0..4).map(|_| pool.allocate(0, 64, 0)).collect();
    assert_eq!(pool.stats(), PoolStats { used: 256, idle: 0 });
    drop(held);
}
#[test]
fn shrink_keeps_the_floor_and_spares_buffers_in_use() {
    let pool = BufPool::new(1 << 20);
    let small: Vec<_> = (0..4).map(|_| pool.allocate(0, 16, 0)).collect();
    let large: Vec<_> = (0..4).map(|_| pool.allocate(0, 256, 0)).collect();
    let kept = pool.allocate(0, 256, 0);
    drop((small, large));
    assert_eq!(
        pool.stats(),
        PoolStats {
            used: 256,
            idle: 1088
        }
    );
    // Large classes go first; the floor may keep a mix.
    assert_eq!(pool.shrink(300), 3 * 256 + 16);
    assert_eq!(
        pool.stats(),
        PoolStats {
            used: 256,
            idle: 256 + 3 * 16
        }
    );
    assert_eq!(pool.shrink(0), 304);
    assert_eq!(pool.stats(), PoolStats { used: 256, idle: 0 });
    drop(kept);
    assert_eq!(pool.stats(), PoolStats { used: 0, idle: 256 });
}
#[test]
fn frozen_buffer_returns_to_pool_after_last_clone() {
    let pool = BufPool::new(16);
    let mut b = pool.allocate(2, 10, 0);
    b.append(b"0123456789");
    let ptr = b.as_slice().as_ptr();
    let frozen = b.freeze();
    let tail = frozen.slice(4..);
    let mut clone = frozen.clone();
    clone.advance(1);
    assert_eq!(&*tail, b"456789");
    assert_eq!(clone.as_ref(), b"123456789");
    assert!(frozen.slice(..0).is_empty());
    drop(frozen);
    drop(clone);
    assert_eq!(pool.stats(), PoolStats { used: 16, idle: 0 });
    drop(tail);
    assert_eq!(pool.stats(), PoolStats { used: 0, idle: 16 });
    assert_eq!(pool.allocate(2, 10, 0).as_slice().as_ptr(), ptr);
}
#[test]
#[should_panic(expected = "out of")]
fn frozen_slice_rejects_out_of_range() {
    let mut b = BufPool::new(16).allocate(0, 4, 0);
    b.append(b"abcd");
    let _ = b.freeze().slice(2..5);
}
#[test]
fn copying_round_trip_preserves_backpressure_and_half_close() {
    let (io, peer) = tokio::io::duplex(2);
    let pool = BufPool::new(64);
    let mut io = Box::pin(compat::into_tokio(
        compat::from_tokio(io, pool.clone()),
        pool,
    ));
    let mut peer = Box::pin(peer);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(
        io.as_mut().poll_write(&mut cx, b"abc"),
        Poll::Ready(Ok(3))
    ));
    assert!(io.as_mut().poll_shutdown(&mut cx).is_pending());
    fn read<R: AsyncRead>(io: Pin<&mut R>, cx: &mut Context<'_>, n: usize) -> Vec<u8> {
        let mut bytes = vec![0; n];
        let mut buf = ReadBuf::new(&mut bytes);
        assert!(matches!(io.poll_read(cx, &mut buf), Poll::Ready(Ok(()))));
        buf.filled().to_vec()
    }
    assert_eq!(read(peer.as_mut(), &mut cx, 3), b"ab");
    assert!(matches!(
        io.as_mut().poll_shutdown(&mut cx),
        Poll::Ready(Ok(()))
    ));
    assert_eq!(read(peer.as_mut(), &mut cx, 3), b"c");
    assert_eq!(read(peer.as_mut(), &mut cx, 3), b"");
    assert!(matches!(
        peer.as_mut().poll_write(&mut cx, b"ok"),
        Poll::Ready(Ok(2))
    ));
    assert_eq!(read(io.as_mut(), &mut cx, 1), b"o");
    assert_eq!(read(io.as_mut(), &mut cx, 1), b"k");
    assert!(matches!(
        peer.as_mut().poll_shutdown(&mut cx),
        Poll::Ready(Ok(()))
    ));
    assert_eq!(read(io.as_mut(), &mut cx, 1), b"");
}

#[test]
fn framing_can_be_encoded_in_place_on_reused_storage() {
    let pool = BufPool::new(8);
    let mut previous = pool.allocate(0, 8, 0);
    previous.append(&[255; 8]);
    drop(previous);
    let mut buf = pool.allocate(3, 2, 3);
    let payload = buf.as_slice().as_ptr();
    buf.append(b"ok");
    let header = buf.prepend_zeroed(3).unwrap();
    assert_eq!(header, &[0; 3]);
    assert_eq!(header.as_ptr().wrapping_add(3), payload);
    header[0] = 2;
    let trailer = buf.append_zeroed(3).unwrap();
    assert_eq!(trailer, &[0; 3]);
    assert_eq!(trailer.as_ptr(), payload.wrapping_add(2));
    trailer[2] = 1;
    assert!(buf.prepend_zeroed(1).is_none());
    assert!(buf.append_zeroed(usize::MAX).is_none());
    assert_eq!(buf.as_slice(), &[2, 0, 0, b'o', b'k', 0, 0, 1]);
}

#[test]
fn payload_can_be_transformed_in_place_in_split_views() {
    let pool = BufPool::new(1 << 16);
    let mut buf = pool.allocate(4, 12, 0);
    buf.append(b"headerbody!!");
    let mut head = buf.split_to(6);
    head.as_mut_slice().make_ascii_uppercase();
    buf.as_mut_slice()[4..].copy_from_slice(b"??");
    assert_eq!(head.as_slice(), b"HEADER");
    assert_eq!(buf.as_slice(), b"body??");
    // In-place edits keep the framing space and survive advance/truncate.
    buf.advance(1);
    buf.truncate(3);
    buf.as_mut_slice()[0] = b'O';
    assert_eq!(buf.as_slice(), b"Ody");
    assert!(buf.prepend(b"b"));
    assert_eq!(buf.as_slice(), b"bOdy");
    assert_eq!(head.headroom(), 4);
}

#[test]
fn reads_fill_spare_space_then_commit_and_truncate() {
    let pool = BufPool::new(1 << 16);
    let mut buf = pool.allocate(8, 32, 16);
    let spare = buf.spare_mut();
    // Payload capacity only; the 16 reserved trailer bytes are excluded.
    assert!(spare.len() >= 32);
    // Simulate a short socket read into the spare space.
    spare[..5].copy_from_slice(b"hello");
    buf.commit(5);
    assert_eq!(buf.as_slice(), b"hello");
    assert_eq!(buf.headroom(), 8);
    buf.truncate(2);
    assert_eq!(buf.as_slice(), b"he");
    buf.truncate(10);
    assert_eq!(buf.as_slice(), b"he");
    assert!(buf.prepend(b"!"));
    assert_eq!(buf.as_slice(), b"!he");
}

#[test]
#[should_panic]
fn commit_beyond_tailroom_panics() {
    let pool = BufPool::new(1 << 16);
    let mut buf = pool.allocate(0, 4, 0);
    let room = buf.tailroom();
    buf.commit(room + 1);
}

#[test]
fn reads_cannot_consume_reserved_trailer_space() {
    let pool = BufPool::new(1 << 16);
    let mut buf = pool.allocate(5, 100, 16);
    let spare = buf.spare_mut().len();
    // The reserved 16 trailer bytes are never offered to reads.
    assert!(buf.tailroom() >= spare + 16);
    let fill = vec![7u8; spare];
    buf.spare_mut().copy_from_slice(&fill);
    buf.commit(spare);
    assert!(buf.spare_mut().is_empty());
    // A trailer (for example an AEAD tag) still fits after a full read.
    assert!(buf.append(&[0u8; 16]));
}

#[test]
fn packet_tail_follows_the_buffer_on_the_wire() {
    use rivulet_core::packet::{Offload, Packet};
    let pool = BufPool::new(1 << 16);
    let mut head = pool.allocate(8, 4, 0);
    head.append(b"head");
    let plain = Packet::new(head, Offload::none());
    assert!(plain.tail.is_empty());
    assert_eq!((plain.len(), plain.tail_len()), (4, 0));
    assert_eq!(plain.to_vec(), b"head");

    let mut payload = pool.allocate(0, 16, 0);
    payload.append(b"0123456789");
    let shared = payload.freeze();
    let mut head = pool.allocate(8, 4, 0);
    head.append(b"head");
    let packet = Packet::with_tail(head, shared.slice(2..6), Offload::none());
    assert_eq!(packet.len(), 8);
    assert_eq!(packet.parts().collect::<Vec<_>>(), [&b"head"[..], b"2345"]);
    assert_eq!(packet.to_vec(), b"head2345");
    assert!(!packet.is_empty());

    // An empty tail is not kept.
    let head = pool.allocate(0, 0, 0);
    let empty = Packet::with_tail(head, shared.slice(3..3), Offload::none());
    assert!(empty.tail.is_empty() && empty.is_empty());

    // A tail of several parts, in order.
    let mut head = pool.allocate(8, 4, 0);
    head.append(b"head");
    let parts = vec![shared.slice(0..2), shared.slice(5..5), shared.slice(7..10)];
    let packet = Packet::with_tails(head, parts, Offload::none());
    assert_eq!(packet.tail.len(), 2);
    assert_eq!((packet.len(), packet.tail_len()), (9, 5));
    assert_eq!(packet.to_vec(), b"head01789");
}
