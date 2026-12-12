//! Paired with switch.mjs. Time only successful overlay transfers on a warm map.
use cmspark_lease::{Holder, Registry};
use std::{hint::black_box, time::Instant};

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .map(|arg| arg.parse::<usize>().unwrap());
    let threads = args.next().unwrap();
    let iterations = args.next().unwrap();
    let rounds = args.next().unwrap();
    let mut r = Registry::default();
    for i in 0..threads {
        r.release(&i.to_string(), 0).unwrap();
    }
    let mut sum = 0;
    for _ in 0..rounds {
        let start = Instant::now();
        for i in 0..iterations {
            let id = if i % 2 == 0 { "0" } else { "1" };
            let rev = r.get(id).unwrap().rev;
            let result = r.claim(id, Holder::Overlay, rev).unwrap();
            sum += black_box(result).released.map_or(0, |s| s.rev);
        }
        println!("{} {}", start.elapsed().as_nanos(), sum);
    }
}
