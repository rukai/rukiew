//! `rukiew --trace FILE`: where the time of every request goes, logged to stderr as each step
//! finishes and written to FILE as a timeline to open in <https://ui.perfetto.dev>.
//!
//! The timeline is in Chrome's JSON trace format. Each span with no parent, such as a request, is
//! shown as a process, and the spans within it on its threads, which we call lanes here.
//! A lane must be strictly nested: a slice can only end after every slice that started on the lane
//! after it. Spans run concurrently, such as the futures of a `tokio::join!`, are not, so a span
//! goes on the lane of its parent only while the parent is the innermost span open on it, and
//! otherwise on a new lane of its own, named after it. Concurrent work is shown side by side.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use tracing::Subscriber;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{self, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;

/// Log every span to stderr as it closes, and write every span to a timeline at `path`.
pub fn start(path: &Path) -> Result<()> {
    let timeline = Timeline::create(path)?;
    let log = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        // `time.busy` is the time spent running and `time.idle` the time spent waiting, such as on
        // GitHub, so a step's wall time is their sum
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
        .with_target(false)
        .compact();
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry().with(log).with(timeline),
    )
    .context("tracing was already started")?;
    eprintln!(
        "writing a timeline to {}, open it in https://ui.perfetto.dev",
        path.display()
    );
    Ok(())
}

/// The layer writing the timeline, see the [module documentation](self).
struct Timeline {
    start: Instant,
    state: Mutex<State>,
}

struct State {
    file: File,
    /// Whether an event was written yet, every later one is preceded by a comma.
    written: bool,
    /// The spans open on each lane, innermost last, indexed by the lane's id.
    lanes: Vec<Vec<Id>>,
    /// The id of the next process, one per span with no parent.
    next_process: u64,
}

/// What is kept about an open span, in its extensions.
struct Slice {
    /// Microseconds since the timeline started.
    start: f64,
    process: u64,
    lane: usize,
    args: Map<String, Value>,
}

impl Timeline {
    fn create(path: &Path) -> Result<Timeline> {
        let mut file = File::create(path)
            .with_context(|| format!("failed to create the timeline {}", path.display()))?;
        file.write_all(b"[\n]")?;
        Ok(Timeline {
            start: Instant::now(),
            state: Mutex::new(State {
                file,
                written: false,
                lanes: Vec::new(),
                next_process: 1,
            }),
        })
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_nanos() as f64 / 1000.0
    }
}

impl State {
    /// Append an event, keeping the file a complete JSON array that ends in `\n]`, so it can be
    /// opened whenever and however rukiew stops.
    fn write(&mut self, event: Value) {
        let separator = if self.written { "," } else { "" };
        self.written = true;
        let text = format!("{separator}\n{event}\n]");
        // a failed write loses an event of the timeline, not worth stopping rukiew for
        let _ = self
            .file
            .seek(SeekFrom::End(-2))
            .and_then(|_| self.file.write_all(text.as_bytes()));
    }

    /// Start a lane in `process`, shown with `name`.
    fn new_lane(&mut self, process: u64, name: &str) -> usize {
        let lane = self.lanes.len();
        self.lanes.push(Vec::new());
        for (key, value) in [
            ("thread_name", json!({ "name": name })),
            ("thread_sort_index", json!({ "sort_index": lane })),
        ] {
            self.write(
                json!({ "ph": "M", "name": key, "pid": process, "tid": lane, "args": value }),
            );
        }
        lane
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Timeline {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: layer::Context<'_, S>) {
        let span = ctx.span(id).expect("the span is open");
        let mut args = Map::new();
        attrs.record(&mut Args(&mut args));
        let parent = span.parent().and_then(|p| {
            p.extensions()
                .get::<Slice>()
                .map(|s| (p.id(), s.process, s.lane))
        });

        let mut state = self.state.lock().unwrap();
        let (process, lane) = match parent {
            Some((parent, process, lane)) if state.lanes[lane].last() == Some(&parent) => {
                (process, lane)
            }
            // a sibling is still open on the parent's lane
            Some((_, process, _)) => (process, state.new_lane(process, span.name())),
            None => {
                let process = state.next_process;
                state.next_process += 1;
                // such as `request GET /`
                let mut name = span.name().to_owned();
                for value in args.values() {
                    name.push(' ');
                    match value {
                        Value::String(s) => name.push_str(s),
                        other => name.push_str(&other.to_string()),
                    }
                }
                for (key, value) in [
                    ("process_name", json!({ "name": name })),
                    ("process_sort_index", json!({ "sort_index": process })),
                ] {
                    state.write(json!({ "ph": "M", "name": key, "pid": process, "args": value }));
                }
                (process, state.new_lane(process, span.name()))
            }
        };
        state.lanes[lane].push(id.clone());
        drop(state);

        span.extensions_mut().insert(Slice {
            start: self.now(),
            process,
            lane,
            args,
        });
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: layer::Context<'_, S>) {
        let span = ctx.span(id).expect("the span is open");
        if let Some(slice) = span.extensions_mut().get_mut::<Slice>() {
            values.record(&mut Args(&mut slice.args));
        }
    }

    fn on_close(&self, id: Id, ctx: layer::Context<'_, S>) {
        let end = self.now();
        let span = ctx.span(&id).expect("the span is open");
        let Some(slice) = span.extensions_mut().remove::<Slice>() else {
            return;
        };
        let mut state = self.state.lock().unwrap();
        // the innermost span of its lane, as a span's children close before it
        let open = &mut state.lanes[slice.lane];
        if let Some(i) = open.iter().rposition(|open| *open == id) {
            open.remove(i);
        }
        state.write(json!({
            "ph": "X",
            "name": span.name(),
            "ts": slice.start,
            "dur": end - slice.start,
            "pid": slice.process,
            "tid": slice.lane,
            "args": slice.args,
        }));
    }
}

/// Collects a span's fields as the arguments shown for its slice.
struct Args<'a>(&'a mut Map<String, Value>);

impl Visit for Args<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.into());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(field.name().to_owned(), value.into());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.insert(field.name().to_owned(), value.into());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().to_owned(), value.into());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0
            .insert(field.name().to_owned(), format!("{value:?}").into());
    }
}
