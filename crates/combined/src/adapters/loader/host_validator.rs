//! The host validator's per-run holder (SPEC.md, Loader output, validation pipeline step 1): it
//! checks the text a `load` run's result stringifies to against the run's record schema, and
//! answers what the run's output is once the loader has settled. It names no JS engine; the
//! isolate hands it the text through a host function.

use std::cell::RefCell;

use serde_json::Value;

use crate::core::{
    check_result_records, result_problem, InvalidOutput, RecordType, RecordTypeRegistry, Schema,
    SchemaRoot,
};
use crate::ports::{LoaderOutput, RecordRefusal, RecordSchema};

enum CheckSchema {
    Shipped(&'static Schema),
    Own(Schema),
}

impl CheckSchema {
    fn schema(&self) -> &Schema {
        match self {
            CheckSchema::Shipped(schema) => schema,
            CheckSchema::Own(schema) => schema,
        }
    }
}

struct Checked {
    text: String,
    verdict: Result<(), RecordRefusal>,
}

pub(super) struct HostValidator {
    record_type: String,
    schema: CheckSchema,
    checked: RefCell<Option<Checked>>,
}

impl HostValidator {
    /// Builds the validator for `record_schema`; the reason when it can't be used.
    pub(super) fn new(record_schema: &RecordSchema) -> Result<HostValidator, String> {
        let (record_type, schema) = match record_schema {
            RecordSchema::Registry(name) => {
                let registry = RecordTypeRegistry::shipped()
                    .map_err(|error| format!("the record types failed to load: {error}"))?;
                let record_type = RecordType::from_name(name)
                    .ok_or_else(|| format!("{name} isn't a registry record type"))?;
                (
                    name.clone(),
                    CheckSchema::Shipped(registry.schema(record_type)),
                )
            }
            RecordSchema::Kind {
                record_type,
                schema,
            } => {
                let value = serde_json::from_str::<Value>(schema)
                    .map_err(|_| "the kind's record schema isn't JSON".to_owned())?;
                let schema = Schema::from_value_limited(value, SchemaRoot::Object)
                    .map_err(|error| format!("the kind's record schema was refused: {error}"))?;
                (record_type.clone(), CheckSchema::Own(schema))
            }
        };
        Ok(HostValidator {
            record_type,
            schema,
            checked: RefCell::new(None),
        })
    }

    /// What the daemon would refuse in a result with this text, for `ctx.check`. It leaves the
    /// kept verdict alone.
    pub(super) fn problem(&self, text: &str) -> Option<String> {
        result_problem(self.schema.schema(), &self.record_type, text)
    }

    /// Checks the text the run's result stringified to, and keeps the verdict for that text.
    pub(super) fn check(&self, text: String) {
        let verdict = check_result_records(self.schema.schema(), &self.record_type, &text).map_err(
            |InvalidOutput {
                 index,
                 pointer,
                 summary,
             }| RecordRefusal {
                index,
                pointer,
                summary,
            },
        );
        *self.checked.borrow_mut() = Some(Checked { text, verdict });
    }

    /// What the run's output comes to: a returned text is the text that was checked, or a
    /// refusal when no text was checked or the run returned another.
    pub(super) fn verdict(&self, output: LoaderOutput) -> LoaderOutput {
        let LoaderOutput::Returned(text) = output else {
            return output;
        };
        match self.checked.borrow_mut().take() {
            Some(Checked {
                text: checked,
                verdict,
            }) if checked == text => match verdict {
                Ok(()) => LoaderOutput::Returned(checked),
                Err(refusal) => LoaderOutput::Refused(refusal),
            },
            _ => LoaderOutput::Refused(RecordRefusal {
                index: None,
                pointer: String::new(),
                summary: "the run's result isn't the text the host validator checked".to_owned(),
            }),
        }
    }
}
