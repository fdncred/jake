//! What a large result costs before jake draws it: formatting its rows into
//! cells on the engine thread, and the column work the table does with
//! every row. Run with `cargo bench --bench large_data`.

use std::hint::black_box;
use std::time::{Duration, SystemTime};

use criterion::{
    BenchmarkGroup, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main,
    measurement::WallTime,
};
use jake::format::{ColumnSet, Formatter};
use jake::profile::Profile;
use nu_engine::eval_block;
use nu_protocol::debugger::WithoutDebug;
use nu_protocol::engine::{EngineState, Stack, StateWorkingSet};
use nu_protocol::{DateTime, PipelineData, Record, Span, Value};

/// Row counts to time: a large CSV file, and ten times that.
const SIZES: [usize; 2] = [100_000, 1_000_000];

/// Rows for the session whose colors are closures, which run once a cell.
const CLOSURE_ROWS: usize = 100_000;

/// Colors filesizes, dates and text with closures, as many configs do. The
/// date's reads the clock, as a "how old is it" color must, and the text's
/// colors a hex code with itself, with a regex for each cell.
const CLOSURE_STYLES: &str = r#"
$env.config.color_config.filesize = {|e| if $e == 0b { 'black' } else if $e < 1mb { 'blue' } else { 'cyan' } }
$env.config.color_config.datetime = {|| (date now) - $in | if $in < 1hr { 'red' } else if $in < 1day { 'yellow' } else { 'green' } }
$env.config.color_config.string = {|| if $in =~ '^#[a-fA-F\d]{6}' { $in } else if $in =~ '^#[a-fA-F\d]{3}' { $in } else { 'default' } }
"#;

/// `rows` orders with an int, a string, a float, a filesize and a date, as
/// `open orders.csv | into datetime placed` might give.
fn orders(rows: usize) -> Vec<Value> {
    let span = Span::unknown();
    // 2024-01-01, in seconds since 1970.
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_704_067_200);
    (0..rows)
        .map(|n| {
            let number = i64::try_from(n).expect("a row count fits in i64");
            let mut record = Record::with_capacity(5);
            record.push("id", Value::int(number, span));
            record.push(
                "customer",
                Value::string(format!("customer {}", n % 997), span),
            );
            record.push("total", Value::float(number as f64 * 1.25, span));
            record.push("size", Value::filesize(number * 1024, span));
            let placed = start + Duration::from_secs(60 * n as u64);
            record.push(
                "placed",
                Value::date(
                    DateTime::from_system_time(placed).expect("a date in range"),
                    span,
                ),
            );
            Value::record(record, span)
        })
        .collect()
}

/// A session with Nushell's commands whose config colors with
/// [`CLOSURE_STYLES`].
fn session_with_closure_styles() -> (EngineState, Stack) {
    let mut engine_state =
        nu_command::add_shell_command_context(nu_cmd_lang::create_default_context());
    let mut stack = Stack::new();
    let block = {
        let mut working_set = StateWorkingSet::new(&engine_state);
        let block = nu_parser::parse(&mut working_set, None, CLOSURE_STYLES.as_bytes(), false);
        assert!(working_set.parse_errors.is_empty(), "the styles parse");
        engine_state
            .merge_delta(working_set.render())
            .expect("the styles merge");
        block
    };
    eval_block::<WithoutDebug>(&engine_state, &mut stack, &block, PipelineData::empty())
        .expect("the styles evaluate");
    let config = stack.get_config(&engine_state);
    assert!(
        matches!(
            config.color_config.get("datetime"),
            Some(Value::Closure { .. })
        ),
        "the date color is a closure"
    );
    (engine_state, stack)
}

/// Times formatting `values` with `formatter`, named `name`.
fn bench_format(
    group: &mut BenchmarkGroup<'_, WallTime>,
    name: &str,
    formatter: &Formatter,
    values: &[Value],
) {
    group.throughput(Throughput::Elements(values.len() as u64));
    group.bench_with_input(
        BenchmarkId::new(name, values.len()),
        values,
        |bench, values| {
            bench.iter(|| {
                let mut columns = ColumnSet::default();
                black_box(formatter.rows(values, &mut columns, 0))
            });
        },
    );
}

fn large_data(criterion: &mut Criterion) {
    let engine_state = nu_cmd_lang::create_default_context();
    let stack = Stack::new();
    let formatter = Formatter::new(&engine_state, &stack, None);
    let mut group = criterion.benchmark_group("large_data");
    group.sample_size(10);
    for rows in SIZES {
        let values = orders(rows);
        bench_format(&mut group, "format_rows", &formatter, &values);
        let mut columns = ColumnSet::default();
        let formatted = formatter.rows(&values, &mut columns, 0);
        let table = formatter.list_table(columns, formatted);
        group.bench_with_input(
            BenchmarkId::new("profile_column", rows),
            &table,
            |bench, table| {
                bench.iter(|| black_box(Profile::of(table, 1)));
            },
        );
    }
    let (engine_state, stack) = session_with_closure_styles();
    let formatter = Formatter::new(&engine_state, &stack, None);
    bench_format(
        &mut group,
        "format_rows_closure_styles",
        &formatter,
        &orders(CLOSURE_ROWS),
    );
    group.finish();
}

criterion_group!(benches, large_data);
criterion_main!(benches);
