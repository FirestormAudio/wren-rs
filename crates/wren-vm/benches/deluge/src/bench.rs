//! Runs the programs and reports the results.

use alloc::boxed::Box;
use alloc::ffi::CString;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::c_vm::CVm;
use crate::programs::{PROGRAMS, Program};
use crate::{heap, platform};

// The settings of `wren-firmware`, for both VMs.
pub const INITIAL_HEAP_SIZE: usize = 1 << 20;
pub const MIN_HEAP_SIZE: usize = 1 << 18;
pub const HEAP_GROWTH_PERCENT: usize = 50;
/// Lets the Rust VM report an error instead of running out of memory.
const MAX_HEAP_SIZE: usize = 48 << 20;

/// What a script printed.
#[derive(Clone)]
pub struct Output(Rc<RefCell<Vec<u8>>>);

impl Output {
    fn new() -> Self {
        // Large enough to not grow during a measurement.
        Self(Rc::new(RefCell::new(Vec::with_capacity(4096))))
    }

    fn append(&self, text: &[u8]) {
        self.0.borrow_mut().extend_from_slice(text);
    }

    /// The text, without the line with the time that the script measured.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow())
            .lines()
            .filter(|line| !line.starts_with("elapsed: "))
            .fold(String::new(), |text, line| text + line + "\n")
    }

    pub fn into_raw(self) -> *const Self {
        Box::into_raw(Box::new(self))
    }

    /// # Safety
    /// `raw` is from `into_raw`, and not used again.
    pub unsafe fn from_raw(raw: *const Self) -> Self {
        // SAFETY: the caller's promise.
        *unsafe { Box::from_raw(raw.cast_mut()) }
    }

    /// # Safety
    /// `raw` is from `into_raw`, and `from_raw` was not called.
    pub unsafe fn append_raw(raw: *const Self, text: &[u8]) {
        // SAFETY: the caller's promise.
        unsafe { &*raw }.append(text);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Engine {
    C,
    Rust,
}

/// The measurements of one program, or of creating a VM.
#[derive(Default)]
struct Samples {
    /// Microseconds.
    times: Vec<u64>,
    peak: usize,
    longest_pause: Option<u32>,
    used_sdram: bool,
}

impl Samples {
    fn min(&self) -> Option<u64> {
        self.times.iter().copied().min()
    }

    fn median(&self) -> Option<u64> {
        let mut times = self.times.clone();
        times.sort_unstable();
        times.get(times.len() / 2).copied()
    }
}

#[derive(Default)]
struct Row {
    /// Of the C VM and the Rust VM.
    samples: [Samples; 2],
    /// What the first run printed.
    expected: Option<String>,
    problem: Option<String>,
}

/// One measurement to do.
#[derive(Clone, Copy)]
pub struct Step {
    program: usize,
    run: usize,
    engine: Engine,
}

impl core::fmt::Display for Step {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let program = &PROGRAMS[self.program];
        let engine = match self.engine {
            Engine::C => "C",
            Engine::Rust => "Rust",
        };
        let run = self.run + 1;
        write!(f, "{} {run}/{} {engine}", program.name, program.runs)
    }
}

/// All measurements. The VMs take turns, also in being first.
pub fn steps() -> Vec<Step> {
    let mut steps = Vec::new();
    for (program, Program { runs, .. }) in PROGRAMS.iter().enumerate() {
        for run in 0..*runs {
            let mut engines = [Engine::C, Engine::Rust];
            if run % 2 == 1 {
                engines.reverse();
            }
            for engine in engines {
                if engine == Engine::C || !cfg!(feature = "c-only") {
                    steps.push(Step {
                        program,
                        run,
                        engine,
                    });
                }
            }
        }
    }
    steps
}

pub struct Results {
    rows: [Row; PROGRAMS.len()],
    /// Creating a VM.
    startup: [Samples; 2],
}

impl Results {
    pub fn new() -> Self {
        Self {
            rows: Default::default(),
            startup: Default::default(),
        }
    }

    /// Run a program in a new VM.
    pub fn measure(&mut self, step: Step) {
        let source = PROGRAMS[step.program].source();
        let output = Output::new();
        let c_source = CString::new(source.as_str()).expect("no zero bytes");

        let before = heap::live();
        heap::reset_peak();
        let start = platform::micros();
        let (created, finished, startup_peak, result, pause);
        match step.engine {
            Engine::C => {
                let mut vm = CVm::new(&output);
                created = platform::micros();
                startup_peak = heap::peak();
                result = vm.interpret(&c_source);
                finished = platform::micros();
                pause = Some(vm.longest_pause());
            }
            Engine::Rust => {
                let sink = output.clone();
                let mut vm = wren_vm::Vm::new(wren_vm::Config {
                    write: Box::new(move |text| sink.append(text)),
                    initial_heap_size: INITIAL_HEAP_SIZE,
                    min_heap_size: MIN_HEAP_SIZE,
                    heap_growth_percent: HEAP_GROWTH_PERCENT,
                    max_heap_size: MAX_HEAP_SIZE,
                    clock: || platform::micros() as f64 / 1e6,
                    time_collections: true,
                    ..wren_vm::Config::default()
                });
                created = platform::micros();
                startup_peak = heap::peak();
                result = vm
                    .interpret("main", &source)
                    .map_err(|error| error.to_string());
                finished = platform::micros();
                pause = Some((vm.stats().longest_pause * 1e6) as u32);
            }
        }
        let peak = heap::peak();
        let used_sdram = heap::used_sdram();
        let leaked = heap::live() - before;

        let engine = step.engine as usize;
        let startup = &mut self.startup[engine];
        startup.times.push(created - start);
        startup.peak = startup.peak.max(startup_peak - before);

        let row = &mut self.rows[step.program];
        let samples = &mut row.samples[engine];
        samples.times.push(finished - created);
        samples.peak = samples.peak.max(peak - before);
        samples.longest_pause = samples.longest_pause.max(pause);
        samples.used_sdram |= used_sdram;

        let text = output.text();
        let expected = row.expected.get_or_insert_with(|| text.clone());
        let problem = if let Err(error) = result {
            Some(format!("{step} failed: {error}\n{text}"))
        } else if text != *expected {
            Some(format!("{step} printed:\n{text}instead of:\n{expected}"))
        } else if leaked != 0 {
            Some(format!("{step} leaked {leaked} bytes"))
        } else {
            None
        };
        row.problem = row.problem.take().or(problem);
    }

    /// The table, and the first problem of each program.
    pub fn report(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(format!(
            "{:<13}|{:^19}|{:^19}|{:^6}|{:^15}|{:^15}|",
            "", "C ms", "Rust ms", "ratio", "peak heap KiB", "longest GC ms",
        ));
        lines.push(format!(
            "{:<13}|{:>9} {:>9}|{:>9} {:>9}|{:>6}|{:>7} {:>7}|{:>7} {:>7}| {}",
            "", "min", "median", "min", "median", "median", "C", "Rust", "C", "Rust", "output"
        ));
        for (program, row) in PROGRAMS.iter().zip(&self.rows) {
            let spilled = row.samples.iter().any(|samples| samples.used_sdram);
            let verdict = match (&row.problem, spilled) {
                (Some(_), _) => "PROBLEM, see below",
                (None, true) => "same (used SDRAM)",
                (None, false) => "same",
            };
            lines.push(line(program.name, &row.samples, verdict));
        }
        lines.push(line("new VM", &self.startup, ""));
        for problem in self.rows.iter().filter_map(|row| row.problem.as_ref()) {
            lines.extend(problem.lines().map(ToString::to_string));
        }
        lines
    }
}

fn line(name: &str, [c, rust]: &[Samples; 2], verdict: &str) -> String {
    let ms = |micros: Option<u64>| match micros {
        Some(micros) => format!("{}.{:03}", micros / 1000, micros % 1000),
        None => "-".to_string(),
    };
    let ratio = match (c.median(), rust.median()) {
        (Some(c), Some(rust)) => format!("{:.2}", rust as f64 / c as f64),
        _ => "-".to_string(),
    };
    let kib = |samples: &Samples| match samples.times.len() {
        0 => "-".to_string(),
        _ => samples.peak.div_ceil(1024).to_string(),
    };
    let pause = |samples: &Samples| ms(samples.longest_pause.map(u64::from));
    format!(
        "{name:<13}|{:>9} {:>9}|{:>9} {:>9}|{ratio:>6}|{:>7} {:>7}|{:>7} {:>7}| {verdict}",
        ms(c.min()),
        ms(c.median()),
        ms(rust.min()),
        ms(rust.median()),
        kib(c),
        kib(rust),
        pause(c),
        pause(rust),
    )
}
