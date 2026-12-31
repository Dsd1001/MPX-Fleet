use super::core::stream_of;
use super::*;
use crate::handshake::{self, Hello, Limits};
use std::collections::VecDeque;
use tokio::net::{TcpListener, TcpStream};

struct Random(u64);
impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// Byte number i of stream id.
fn byte(id: u64, i: u64) -> u8 {
    (i.wrapping_mul(31) ^ (i >> 8) ^ id) as u8
}

struct Line {
    refs: [Ref; 2],
    up: bool,
    delay: [u64; 2],
    /// Frames on their way with the time of arrival, by receiver.
    wire: [VecDeque<(Instant, Frame)>; 2],
    busy: [Instant; 2],
    stuck: Instant,
}

/// Two sessions on simulated lines of different speeds that stall and break.
/// All bytes must arrive once and in order, and nothing may be left behind.
#[allow(clippy::needless_range_loop)]
fn simulate(seed: u64, mode: Mode, harsh: bool) {
    let mut random = Random(seed);
    let start = Instant::now();
    let mut now = start;
    let limits = Limits { payload: 32768, record: 65536, streams: 2048, carriers: 8 };
    let mut ends = [Core::new(false, mode, now), Core::new(true, mode, now)];
    let n = 1 + random.below(6);
    let join = |ends: &mut [Core; 2], id: u64, now: Instant| {
        let generation = ends[0].next_generation(id);
        let rate = 1e6 * (1 + id) as f64;
        let a = ends[0].add_carrier(id, generation, format!("r{id}:1"), rate, limits, now).unwrap();
        let b = ends[1].add_carrier(id, generation, format!("r{id}:1"), rate, limits, now).unwrap();
        [a, b]
    };
    let mut lines: Vec<Line> = (1..=n)
        .map(|id| Line {
            refs: join(&mut ends, id, now),
            up: true,
            delay: [1 + random.below(60), 1 + random.below(60)],
            wire: Default::default(),
            busy: [now; 2],
            stuck: now,
        })
        .collect();
    struct Flow {
        id: u64,
        /// Per direction (0 is the request): size, written, read, end seen.
        way: [(u64, u64, u64, bool); 2],
        cancel: bool,
        gone: [bool; 2],
    }
    let mut flows: Vec<Flow> = Vec::new();
    let total = 60;
    let mut steps = 0;
    loop {
        steps += 1;
        if steps > 200_000 {
            for f in flows.iter().filter(|f| !f.gone[0] || !f.gone[1]) {
                println!("flow {} {:?} cancel {} gone {:?}", f.id, f.way, f.cancel, f.gone);
            }
            for c in &ends {
                println!(
                    "server {} ready {} data {} control {} base {} mode {:?}",
                    c.server, c.ready_bytes, c.data_frames, c.control_frames, c.base, c.effective
                );
                for p in c.pending.iter().flatten().take(5) {
                    println!(
                        "  {:?} path {:?} sent {:?} ready {} attempts {}",
                        (stream_of(&p.frame), p.frame.type_id()),
                        p.path,
                        p.sent_at.map(|t| now - t),
                        p.ready,
                        p.attempts
                    );
                }
                for (id, s) in &c.streams {
                    println!(
                        "  stream {id} open {} closed {} tx {} consumed {} limit {} fin {} {} reset {:?} {} rx {} {} of {:?} stop {:?} pending {}",
                        s.open,
                        s.closed,
                        s.tx_next,
                        s.peer_consumed,
                        s.peer_limit,
                        s.write_fin,
                        s.fin_ack,
                        s.send_reset,
                        s.reset_ack,
                        s.rx_read,
                        s.rx_high,
                        s.rx_fin,
                        s.stopped,
                        s.pending
                    );
                }
            }
            panic!("seed {seed}: stuck");
        }
        now += ms(1);
        let since_start = (now - start).as_millis() as u64;
        if (flows.len() as u64) < total
            && random.below(20) == 0
            && let Ok(id) = ends[0].open(now)
        {
            let size = |r: &mut Random| if r.below(4) == 0 { r.below(3_000_000) } else { r.below(5000) };
            let way = [(size(&mut random), 0, 0, false), (size(&mut random), 0, 0, false)];
            flows.push(Flow { id, way, cancel: random.below(10) == 0, gone: [false; 2] });
        }
        for id in std::mem::take(&mut ends[1].opened) {
            let _ = ends[1].accept(id, now); // may have ended already
        }
        // The applications.
        for f in &mut flows {
            for side in 0..2 {
                if f.gone[side]
                    || side == 1 && !ends[1].streams.get(&f.id).is_some_and(|st| st.open)
                    || !ends[side].streams.get(&f.id).is_some_and(|st| st.open)
                {
                    if side == 0 && !f.gone[0] && f.cancel && random.below(500) == 0 {
                        ends[0].close_stream(f.id, now);
                        f.gone[0] = true;
                    }
                    continue;
                }
                if f.cancel && random.below(3000) == 0 {
                    ends[side].close_stream(f.id, now);
                    f.gone[side] = true;
                    continue;
                }
                let (size, written, ..) = f.way[side];
                if written < size {
                    let k = (1 + random.below(70_000)).min(size - written);
                    let mut data = Bytes::from_iter((written..written + k).map(|i| byte(f.id + side as u64, i)));
                    match ends[side].write(f.id, &mut data, now) {
                        Ok(k) => f.way[side].1 += k as u64,
                        Err(_) if f.cancel => f.gone[side] = true,
                        Err(e) => panic!("seed {seed}: {e}"),
                    }
                }
                let ended = f.way[side].1 == size
                    && match ends[side].finish(f.id, now) {
                        Ok(done) => done,
                        Err(_) if f.cancel => true,
                        Err(e) => panic!("seed {seed}: {e}"),
                    };
                let other = &mut f.way[1 - side];
                let mut got = Vec::new();
                if !other.3 {
                    match ends[side].read(f.id, 1 + random.below(300_000) as usize, &mut got, now) {
                        Ok(None) => {
                            assert!(f.cancel || other.2 == other.0);
                            other.3 = true;
                        }
                        Ok(_) => {}
                        Err(_) if f.cancel => f.gone[side] = true,
                        Err(e) => panic!("seed {seed}: {e}"),
                    }
                }
                for b in got {
                    for x in b {
                        assert_eq!(x, byte(f.id + 1 - side as u64, other.2));
                        other.2 += 1;
                    }
                }
                if ended && other.3 || f.gone[side] {
                    ends[side].close_stream(f.id, now);
                    f.gone[side] = true;
                }
            }
        }
        // The network.
        for (k, l) in lines.iter_mut().enumerate() {
            let id = k as u64 + 1;
            if !l.up {
                if random.below(400) == 0 {
                    l.refs = join(&mut ends, id, now);
                    l.up = true;
                }
                continue;
            }
            if harsh && random.below(4000) == 0 {
                l.stuck = now + ms(random.below(3000));
            }
            if harsh && random.below(8000) == 0 || (0..2).any(|e| ends[e].slot(l.refs[e]).is_none()) {
                for e in 0..2 {
                    if let Some(i) = ends[e].slot(l.refs[e]) {
                        ends[e].detach(i, Error::other("cut"), None, now);
                    }
                    l.wire[e].clear();
                }
                l.up = false;
                continue;
            }
            for e in 0..2 {
                while l.wire[e].front().is_some_and(|(at, _)| *at <= now) && l.stuck <= now {
                    let (_, f) = l.wire[e].pop_front().unwrap();
                    if let Err(err) = ends[e].handle(l.refs[e], f, now)
                        && err != Error::Closed
                    {
                        panic!("seed {seed} at {since_start} ms: {err}");
                    }
                }
                ends[e].dispatch(now);
                if l.busy[e] <= now && l.stuck <= now {
                    let mut out = Vec::new();
                    if let Take::Some = ends[e].take(l.refs[e], &mut out, now) {
                        let bytes: usize = out.iter().map(Frame::encoded_len).sum();
                        l.busy[e] = now + ms(bytes as u64 / (1000 * (1 + id)));
                        let at = l.busy[e] + ms(l.delay[e]);
                        l.wire[1 - e].extend(out.into_iter().map(|f| (at, f)));
                    }
                }
            }
        }
        for c in &mut ends {
            if since_start.is_multiple_of(10) {
                c.tick(now);
            }
            c.wakes.clear();
            assert!(c.closed.is_none(), "seed {seed}: {:?}", c.closed);
        }
        let done = flows.len() as u64 == total && flows.iter().all(|f| f.gone[0]);
        if done && ends.iter().all(|c| c.streams.is_empty() && !c.busy()) {
            break;
        }
    }
    for f in flows.iter().filter(|f| !f.cancel) {
        assert!(f.way.iter().all(|w| w.0 == w.1 && w.1 == w.2 && w.3));
    }
    for c in &ends {
        assert_eq!((c.live, c.ready_bytes, c.data_frames, c.control_frames, c.pending.len()), (0, 0, 0, 0, 0));
        assert!(c.carriers.iter().all(|c| c.outstanding == 0 && c.queued == 0 && c.control_outstanding == 0), "seed {seed}: flight left");
    }
}

#[test]
fn simulated() {
    // SEEDS=5000 for a thorough run.
    let seeds = std::env::var("SEEDS").map_or(40, |n| n.parse().unwrap());
    for seed in 0..seeds {
        let mode = [Mode::Auto, Mode::Aggregate, Mode::Protect, Mode::Weighted][(seed % 4) as usize];
        simulate(seed, mode, seed >= 8);
    }
}

/// A peer that has a key and means harm: whatever it sends may end its own
/// session, but nothing else, because a panic would end the whole program.
fn attack(seed: u64) {
    let mut random = Random(seed);
    let mut now = Instant::now();
    let limits = Limits { payload: 32768, record: 65536, streams: 2048, carriers: 8 };
    let server = !seed.is_multiple_of(4);
    let mut end = Core::new(server, [Mode::Auto, Mode::Aggregate, Mode::Protect, Mode::Weighted][(seed / 4 % 4) as usize], now);
    let mut lines: Vec<Ref> = (1..=1 + random.below(3)).map(|id| end.add_carrier(id, 0, format!("r{id}:1"), 1e6, limits, now).unwrap()).collect();
    let (mut next, mut opened, mut theirs, mut ours) = (1u64, 1u64, Vec::new(), Vec::<(u64, u64, u64)>::new());
    for _ in 0..400 {
        now += Duration::from_micros(random.below(20_000) * random.below(20));
        let stream = match random.below(12) {
            0 => random.below(9),
            1 => (1 << 62) - 1 - random.below(3),
            2 if server => {
                opened += 2;
                opened
            }
            _ => 1 + 2 * random.below(opened / 2 + 2),
        };
        let any = |r: &mut Random| match r.below(10) {
            0 => (1 << 62) - 1 - r.below(3),
            1 => 1 << r.below(62),
            2 => r.below(5_000_000),
            3 => 4 << 20,
            _ => r.below(5),
        };
        let mut id = next;
        match random.below(60) {
            0 => id = any(&mut random),
            1..=5 => id = 1 + random.below(next),
            _ => next += 1,
        }
        let f = match random.below(20) {
            0 => Frame::Ping(any(&mut random)),
            1 => Frame::Pong(any(&mut random)),
            2..=5 => Frame::Open { stream, id },
            6..=9 => Frame::Data { stream, offset: any(&mut random), id, data: Bytes::from(vec![7; 1 + random.below(32768) as usize]) },
            10 => Frame::Fin { stream, id, size: any(&mut random) },
            11 => Frame::Reset { stream, id, size: any(&mut random), code: random.below(80) },
            12 => Frame::Stop { stream, id, code: random.below(80) },
            13 => Frame::Consumed { stream, id, size: any(&mut random) },
            14 => Frame::Retire { through: random.below(next + 2) },
            15 => {
                let consumed = any(&mut random);
                Frame::SessionCredit { consumed, maximum: (consumed + any(&mut random)).min((1 << 62) - 1) }
            }
            16 => {
                let consumed = any(&mut random);
                Frame::Credit { stream, consumed, maximum: (consumed + any(&mut random)).min((1 << 62) - 1) }
            }
            17 => Frame::Probe { stream },
            _ => match ours.get(random.below(ours.len().max(1) as u64) as usize) {
                Some(&(kind, stream, id)) if kind == 0x10 && random.below(3) > 0 => Frame::OpenOk { stream, id },
                Some(&(0x10, stream, id)) => Frame::OpenReject { stream, id, code: random.below(80) },
                Some(&(_, stream, id)) => Frame::Ack { stream, id, time: any(&mut random) },
                None => Frame::Ack { stream, id: random.below(9), time: any(&mut random) },
            },
        };
        // Only what can come out of a record.
        let mut record = Vec::new();
        f.encode(&mut record);
        if random.below(30) == 0 {
            let at = random.below(record.len() as u64) as usize;
            record[at] ^= 1 << random.below(8);
        }
        let r = lines[random.below(lines.len() as u64) as usize];
        let mut frames = Vec::new();
        let result = crate::wire::parse_frames(&record.into(), |f| frames.push(f)).and_then(|_| frames.into_iter().try_for_each(|f| end.handle(r, f, now)));
        if result.is_err() && random.below(4) == 0 {
            if let Some(i) = end.slot(r) {
                end.detach(i, Error::other("bad"), None, now);
            }
            if random.below(2) == 0 {
                end.close(Error::Closed, None, now);
            }
        }
        // What the program does with it.
        for id in std::mem::take(&mut end.opened) {
            theirs.push(id);
            if random.below(4) > 0 {
                let _ = end.accept(id, now);
            }
        }
        if !server && random.below(4) == 0 {
            theirs.extend(end.open(now));
        }
        for _ in 0..3 {
            if theirs.is_empty() {
                break;
            }
            let id = theirs[random.below(theirs.len() as u64) as usize];
            match random.below(12) {
                0 => drop(end.finish(id, now)),
                1 => end.close_stream(id, now),
                2..=6 => drop(end.write(id, &mut Bytes::from(vec![1; 1 + random.below(90_000) as usize]), now)),
                _ => drop(end.read(id, 1 + random.below(300_000) as usize, &mut Vec::new(), now)),
            }
        }
        if random.below(3) == 0 {
            end.tick(now);
        }
        end.dispatch(now);
        for (k, line) in lines.iter_mut().enumerate() {
            let mut out = Vec::new();
            end.take(*line, &mut out, now);
            for f in &out {
                match f {
                    Frame::Open { id, .. } | Frame::Data { id, .. } | Frame::Fin { id, .. } | Frame::Reset { id, .. } | Frame::Stop { id, .. } => {
                        ours.push((f.type_id(), stream_of(f), *id));
                    }
                    Frame::Consumed { id, .. } => ours.push((f.type_id(), stream_of(f), *id)),
                    _ => {}
                }
            }
            if end.slot(*line).is_none() && random.below(9) == 0 {
                let id = k as u64 + 1;
                let generation = end.next_generation(id);
                if let Ok(r) = end.add_carrier(id, generation, format!("r{id}:1"), 1e6, limits, now) {
                    *line = r;
                }
            }
        }
        end.wakes.clear();
    }
}

#[test]
fn attacked() {
    let seeds = std::env::var("SEEDS").map_or(2000, |n| n.parse().unwrap());
    let from = std::env::var("FROM").map_or(0, |n| n.parse().unwrap());
    (from..from + seeds).for_each(attack);
}

#[test]
fn noise() {
    let mut random = Random(1);
    for _ in 0..200_000 {
        let record: Vec<u8> = (0..random.below(60)).map(|k| if k == 0 { random.below(40) } else { random.below(256) } as u8).collect();
        let _ = crate::wire::parse_frames(&record.into(), |_| {});
    }
}

async fn pair(lines: u64, mode: Mode) -> (Session, Session, mpsc::UnboundedReceiver<Stream>) {
    let key = crate::crypto::random();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let (client, server) = (Session::new(false, mode, None), Session::new(true, mode, Some(tx)));
    for id in 1..=lines {
        let hello = Hello { session: [7; 16], create: id == 1, carrier: id, generation: 0, capacity: None };
        let c = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (s, _) = listener.accept().await.unwrap();
        c.set_nodelay(true).unwrap();
        s.set_nodelay(true).unwrap();
        let other = async { handshake::accept(s).await?.finish(|h0, proof| handshake::prove(&key, h0, proof).ok_or(3)).await };
        let (a, b) = tokio::join!(handshake::connect(c, &key, &hello, None), other);
        client.add(id, "a:1".into(), 1e9, a.unwrap()).unwrap();
        server.add(id, "b:1".into(), 1e9, b.unwrap()).unwrap();
    }
    (client, server, rx)
}

#[tokio::test(flavor = "multi_thread")]
async fn echo() {
    let (client, server, mut accepted) = pair(4, Mode::Weighted).await;
    tokio::spawn(async move {
        while let Some(st) = accepted.recv().await {
            tokio::spawn(async move {
                st.accept().unwrap();
                let mut got = Vec::new();
                while st.read(100_000, &mut got).await.unwrap() {
                    for b in got.drain(..) {
                        st.write(b).await.unwrap();
                    }
                }
                st.finish().await.unwrap();
            });
        }
    });
    let mut tasks = Vec::new();
    for k in 0..20u64 {
        let client = client.clone();
        tasks.push(tokio::spawn(async move {
            let st = client.open().await.unwrap();
            let size = if k % 5 == 0 { 20_000_000 } else { 3000 * k };
            let write = async {
                let mut at = 0;
                while at < size {
                    let n = (size - at).min(50_000);
                    st.write(Bytes::from_iter((at..at + n).map(|i| byte(k, i)))).await.unwrap();
                    at += n;
                }
                st.finish().await.unwrap();
            };
            let read = async {
                let (mut at, mut got) = (0, Vec::new());
                while st.read(1 << 20, &mut got).await.unwrap() {
                    for b in got.drain(..) {
                        for x in b {
                            assert_eq!(x, byte(k, at));
                            at += 1;
                        }
                    }
                }
                assert_eq!(at, size);
            };
            tokio::join!(write, read);
        }));
    }
    for t in tasks {
        timeout(Duration::from_secs(30), t).await.expect("stuck").unwrap();
    }
    server.close(Error::Closed);
    timeout(Duration::from_secs(2), client.open()).await.ok();
    client.close(Error::Closed);
    client.done().await;
}
