use super::{LogLevel, current_level_priority, is_enabled, set_level, set_level_from_name};

#[test]
fn log_levels_parse_name_priorities_and_filter() {
    assert_eq!(LogLevel::from_name("WARN"), Some(LogLevel::Warning));
    assert_eq!(LogLevel::from_name("unknown"), None);
    assert_eq!(LogLevel::Warning.name(), "warning");
    assert_eq!(LogLevel::Success.priority(), LogLevel::Info.priority());
    assert_eq!(LogLevel::Cyber.priority(), LogLevel::Error.priority());

    assert_eq!(set_level_from_name("warning"), Some(LogLevel::Warning));
    assert_eq!(current_level_priority(), LogLevel::Warning.priority());
    assert!(is_enabled(LogLevel::Error));
    assert!(!is_enabled(LogLevel::Info));
    assert_eq!(set_level_from_name("invalid"), None);
    set_level(LogLevel::Info);
}
