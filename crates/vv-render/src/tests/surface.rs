use super::*;

#[derive(Debug)]
struct Message(&'static str, Option<Box<Message>>);

impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Message {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.1.as_deref().map(|m| m as _)
    }
}

fn validation(source: Message) -> wgpu::Error {
    wgpu::Error::Validation {
        source: Box::new(source),
        description: String::new(),
    }
}

#[test]
fn the_race_is_found_as_wgpu_reports_it() {
    let error = wgpu::Error::Validation {
        source: Box::new(wgpu_core::error::ContextError {
            fn_ident: "Surface::configure",
            source: Box::new(wgpu_core::present::ConfigureSurfaceError::GpuWaitTimeout),
            label: String::new(),
        }),
        description: String::new(),
    };
    assert!(is_configure_race(&error));
}

#[test]
fn other_configure_errors_are_not_the_race() {
    let context = Message(
        "In Surface::configure",
        Some(Box::new(Message("Invalid surface", None))),
    );
    assert!(!is_configure_race(&validation(context)));
}

#[test]
fn only_validation_errors_can_be_the_race() {
    let error = wgpu::Error::OutOfMemory {
        source: Box::new(Message(CONFIGURE_RACE, None)),
    };
    assert!(!is_configure_race(&error));
}
