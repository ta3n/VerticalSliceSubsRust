use crate::error::{AppResult, FieldErrors, Problem};

/// Collects field errors (camelCase JSON names) and fails with the shared 400 `validation` problem.
#[derive(Debug, Default)]
pub struct ValidationErrors(FieldErrors);

impl ValidationErrors {
    pub fn add(&mut self, field: &str, message: impl Into<String>) {
        match self.0.iter_mut().find(|(f, _)| f == field) {
            Some((_, messages)) => messages.push(message.into()),
            None => self.0.push((field.to_owned(), vec![message.into()])),
        }
    }

    /// Required, not whitespace-only, at most `max_length` characters.
    pub fn not_blank(&mut self, field: &str, value: Option<&str>, max_length: usize) {
        match value {
            None => self.add(field, "must not be blank"),
            Some(v) if v.trim().is_empty() => self.add(field, "must not be blank"),
            Some(v) if v.chars().count() > max_length => {
                self.add(field, format!("size must be between 0 and {max_length}"))
            }
            Some(_) => {}
        }
    }

    pub fn into_result(self) -> AppResult<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Problem::validation(self.0).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_messages_per_field_in_order() {
        let mut errors = ValidationErrors::default();
        errors.not_blank("b", Some("   "), 3);
        errors.not_blank("a", Some("four"), 3);
        errors.not_blank("ok", Some("abc"), 3);
        errors.add("b", "second");
        let crate::error::AppError::Problem(problem) = errors.into_result().unwrap_err() else {
            panic!()
        };
        assert_eq!(
            problem.errors.unwrap(),
            vec![
                (
                    "b".to_owned(),
                    vec!["must not be blank".to_owned(), "second".to_owned()]
                ),
                ("a".to_owned(), vec!["size must be between 0 and 3".to_owned()]),
            ]
        );
    }

    #[test]
    fn no_errors_is_ok() {
        assert!(ValidationErrors::default().into_result().is_ok());
    }
}
