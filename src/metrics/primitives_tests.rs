extern crate std;

use std::string::String;

use super::{Counter, Gauge, write_counter, write_gauge, write_percent};

#[test]
fn metric_primitives_and_prometheus_formatting_work() {
    let counter = Counter::new();
    counter.inc();
    counter.add(4);
    assert_eq!(counter.get(), 5);

    let gauge = Gauge::new();
    gauge.set(12);
    gauge.set(4);
    assert_eq!(gauge.get(), 4);
    assert_eq!(gauge.max(), 12);

    let mut output = String::new();
    write_counter(&mut output, "requests_total", "Requests", counter.get());
    write_gauge(&mut output, "heap_bytes", "Heap", 42);
    write_percent(&mut output, "load", "Load", 1234);
    assert!(output.contains("# TYPE requests_total counter"));
    assert!(output.contains("heap_bytes 42"));
    assert!(output.contains("load 12.34"));
}
