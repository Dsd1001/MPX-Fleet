//! Load for rig.
//!
//! load <port> down|up <connections> <megabytes each>
//! load <port> ask <connections> <questions each>    new connection per question
//! load <port> udp <size> <packets>

use std::io::{Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::thread::spawn;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args[1].parse().unwrap();
    let (n, m): (usize, usize) = (args[3].parse().unwrap(), args[4].parse().unwrap());
    let started = Instant::now();
    let connect = move || {
        let c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.set_nodelay(true).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        c
    };
    let mode = args[2].clone();
    if mode == "udp" {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut b = vec![0; 65536];
        let good = (0..m)
            .filter(|i| {
                let p = vec![*i as u8; n];
                s.send(&p).unwrap();
                s.recv(&mut b).is_ok_and(|k| b[..k] == p)
            })
            .count();
        return println!("udp {good}/{m} in {:.2?}", started.elapsed());
    }
    let threads: Vec<_> = (0..n)
        .map(|_| {
            let mode = mode.clone();
            spawn(move || {
                let mut b = vec![0; 256 << 10];
                let mut times = Vec::new();
                match mode.as_str() {
                    "ask" => {
                        for _ in 0..m {
                            let at = Instant::now();
                            let mut c = connect();
                            c.write_all(&1000i64.to_be_bytes()).unwrap();
                            c.read_exact(&mut b[..1000]).unwrap();
                            times.push(at.elapsed().as_secs_f64() * 1000.0);
                        }
                    }
                    "down" => {
                        let mut c = connect();
                        let size = m << 20;
                        c.write_all(&(size as i64).to_be_bytes()).unwrap();
                        let mut got = 0;
                        while got < size {
                            let k = c.read(&mut b).unwrap();
                            assert!(k > 0 && b[..k].iter().all(|&x| x == 0xa5), "broken after {got}");
                            got += k;
                        }
                    }
                    _ => {
                        let mut c = connect();
                        c.write_all(&(-((m << 20) as i64)).to_be_bytes()).unwrap();
                        for _ in 0..m * 4 {
                            c.write_all(&b).unwrap();
                        }
                        c.read_exact(&mut b[..1]).unwrap();
                    }
                }
                times
            })
        })
        .collect();
    let mut times: Vec<f64> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    let took = started.elapsed().as_secs_f64();
    if mode == "ask" {
        if std::env::var_os("TIMES").is_some() {
            eprintln!("{:?}", times.iter().map(|t| t.round() as u32).collect::<Vec<_>>());
        }
        times.sort_by(f64::total_cmp);
        let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        println!("ask {:.0}/s  p50 {:.2} ms  p99 {:.2} ms  max {:.2} ms", times.len() as f64 / took, at(0.5), at(0.99), at(1.0));
    } else {
        println!("{mode} {:.0} Mbit/s in {took:.2} s", (n * m) as f64 * 8.388608 / took);
    }
}
