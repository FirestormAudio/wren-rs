//! Measurements, to be run in release mode:
//! `cargo test --release -p wren-vm measure -- --ignored --nocapture --test-threads 1`

use std::println;
use std::time::{Duration, Instant};

use super::*;

fn heap() -> Heap {
    Heap::new(Limits {
        max: usize::MAX,
        initial: 10 << 20,
        min: 1 << 20,
        growth: 50,
    })
}

fn timed<T>(run: impl FnOnce() -> T) -> (Duration, T) {
    let start = Instant::now();
    let result = run();
    (start.elapsed(), result)
}

fn per(time: Duration, count: usize) -> f64 {
    time.as_secs_f64() * 1e9 / count as f64
}

fn tree(heap: &mut Heap, class: Id<Class>, depth: usize) -> Value {
    let instance = heap.new_instance(class, 3);
    heap.set_field(instance, 0, Value::number(depth as f64));
    if depth > 0 {
        let left = tree(heap, class, depth - 1);
        heap.set_field(instance, 1, left);
        let right = tree(heap, class, depth - 1);
        heap.set_field(instance, 2, right);
    }
    instance.into()
}

#[test]
#[ignore = "a measurement"]
fn measure_trees() {
    let mut heap = heap();
    let class = heap.new_class(Class::default());
    let long_lived = tree(&mut heap, class, 16);
    let (mut paused, mut longest, mut collections) = (Duration::ZERO, Duration::ZERO, 0);
    let mut count = 0;
    let (time, ()) = timed(|| {
        for _ in 0..200 {
            tree(&mut heap, class, 14);
            count += (1 << 15) - 1;
            if heap.should_collect() {
                let (time, ()) = timed(|| {
                    heap.collect(|heap| {
                        heap.mark(class.into());
                        heap.mark(long_lived);
                    });
                });
                paused += time;
                longest = longest.max(time);
                collections += 1;
            }
        }
    });
    println!(
        "trees: {:.1} ns per new instance; {collections} collections, {:.1} ns per new instance, longest {longest:?}",
        per(time.checked_sub(paused).unwrap(), count),
        per(paused, count),
    );
}

#[test]
#[ignore = "a measurement"]
fn measure_pauses() {
    let live = 1 << 20;
    let bytes = |heap: &Heap| heap.size() as f64 / f64::from(1 << 20);
    let report = |name: &str, heap: &mut Heap, roots: &[Value]| {
        let megabytes = bytes(heap);
        let best = (0..5)
            .map(|_| timed(|| heap.collect(|heap| roots.iter().for_each(|&root| heap.mark(root)))))
            .map(|(time, ())| time)
            .min()
            .unwrap();
        let live = best.as_secs_f64() * 1e6 / megabytes;
        let (dead, ()) = timed(|| heap.collect(|_| ()));
        let dead = dead.as_secs_f64() * 1e6 / megabytes;
        println!("{name}: {megabytes:.0} MB, live {live:.0} us/MB, dead {dead:.0} us/MB");
    };

    let mut new = heap();
    let list = new.new_list(List::default());
    let (time, ()) = timed(|| {
        for number in 0..live {
            new.push(list, Value::number(f64::from(number))).unwrap();
        }
    });
    println!("push: {:.1} ns", per(time, live as usize));
    report("list of numbers", &mut new, &[list.into()]);

    let mut new = heap();
    let class = new.new_class(Class::default());
    let root = tree(&mut new, class, 19);
    report("tree of instances", &mut new, &[root]);

    let mut new = heap();
    let class = new.new_class(Class::default());
    let list = new.new_list(List::default());
    for _ in 0..live / 16 {
        let instance = new.new_instance(class, 60);
        new.push(list, instance.into()).unwrap();
    }
    report("instances with 60 fields", &mut new, &[list.into()]);

    let mut new = heap();
    let list = new.new_list(List::default());
    let (time, ()) = timed(|| {
        for _ in 0..live {
            let text = new.string(b"some text");
            new.push(list, text).unwrap();
        }
    });
    println!("new string: {:.1} ns", per(time, live as usize));
    report("list of strings", &mut new, &[list.into()]);

    let mut new = heap();
    let list = new.new_list(List::default());
    let (time, ()) = timed(|| {
        for _ in 0..live {
            let range = new.new_range(Range::default());
            new.push(list, range.into()).unwrap();
        }
    });
    println!("new range: {:.1} ns", per(time, live as usize));
    report("list of ranges", &mut new, &[list.into()]);
}
