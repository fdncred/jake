//! `compare`: two values compared by structure, as a table of differences.

use nu_engine::command_prelude::*;

use crate::structure;

/// Compares its input with its argument by structure.
#[derive(Clone)]
pub(crate) struct Compare;

impl Command for Compare {
    fn name(&self) -> &str {
        "compare"
    }

    fn signature(&self) -> Signature {
        Signature::build("compare")
            .input_output_types(vec![(Type::Any, Type::table())])
            .required(
                "now",
                SyntaxShape::Any,
                "The value to compare the input with, such as `(open new.json)`.",
            )
            .category(Category::Filters)
    }

    fn description(&self) -> &str {
        "Compare two values by structure, such as two files in any formats `open` reads."
    }

    fn extra_description(&self) -> &str {
        "Records compare by key whatever their order. A list of records pairs its rows by a \
         column that tells them apart, such as `id`, and other lists align their equal items. \
         Numbers compare by value, so a YAML `1` equals a JSON `1.0`. Each difference is a row \
         with its change, its path, and what was and is now there."
    }

    fn search_terms(&self) -> Vec<&str> {
        vec!["diff", "difference", "changes", "structural"]
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                description: "Compare a YAML config with the JSON it renders to",
                example: "open config.yaml | compare (open config.json)",
                result: None,
            },
            Example {
                description: "Fail when two exports differ",
                example: "if (open old.csv | compare (open new.csv) | is-not-empty) { exit 1 }",
                result: None,
            },
        ]
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let now: Value = call.req(engine_state, stack, 0)?;
        let was = input.into_value(head)?;
        let found = structure::differences(engine_state, &was, &now, head)?;
        Ok(structure::table(found, head).into_pipeline_data())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_runs_on_two_formats() {
        let text = crate::copy::run_pipeline(
            &crate::engine::test_snapshot(),
            Value::test_nothing(),
            "'a: 1' | from yaml | compare ('{\"a\": 1.0, \"b\": [1]}' | from json) | to nuon",
        );

        assert_eq!(
            text.expect("runs"),
            "[[change, path, was, now]; [added, b, null, [1]]]"
        );
    }
}
