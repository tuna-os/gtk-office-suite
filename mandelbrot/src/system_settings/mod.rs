use gtk::{glib, prelude::*, subclass::prelude::*};
use tracing::error;

#[cfg(target_os = "linux")]
mod linux;

/// The clock format setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, glib::Enum)]
#[enum_type(name = "ClockFormat")]
pub enum ClockFormat {
    /// The 12h format, i.e. AM/PM.
    TwelveHours,
    /// The 24h format.
    TwentyFourHours,
}

impl Default for ClockFormat {
    fn default() -> Self {
        // Use the locale's default clock format as a fallback.
        let local_formatted_time = glib::DateTime::now_local()
            .and_then(|d| d.format("%X"))
            .map(|s| s.to_ascii_lowercase());
        match &local_formatted_time {
            Ok(s) if s.ends_with("am") || s.ends_with("pm") => ClockFormat::TwelveHours,
            Ok(_) => ClockFormat::TwentyFourHours,
            Err(error) => {
                error!("Could not get local formatted time: {error}");
                ClockFormat::TwelveHours
            }
        }
    }
}

/// How often to check whether the local date changed, in seconds.
///
/// A single timeout until midnight would be late after the system was
/// suspended.
const DATE_CHECK_SECONDS: u32 = 60;

/// The local date of the given time, as a number that differs for each day.
fn date_of(time: &glib::DateTime) -> i32 {
    let (year, month, day) = time.ymd();
    year * 10_000 + month * 100 + day
}

/// The date of `now`, if it is not the given one.
fn changed_date(date: i32, now: &glib::DateTime) -> Option<i32> {
    Some(date_of(now)).filter(|today| *today != date)
}

mod imp {
    use std::cell::Cell;

    use super::*;

    #[repr(C)]
    pub struct SystemSettingsClass {
        parent_class: glib::object::Class<glib::Object>,
    }

    unsafe impl ClassStruct for SystemSettingsClass {
        type Type = SystemSettings;
    }

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::SystemSettings)]
    pub struct SystemSettings {
        /// The clock format setting.
        #[property(get, builder(ClockFormat::default()))]
        pub(super) clock_format: Cell<ClockFormat>,
        /// The local date, as `year * 10000 + month * 100 + day`.
        ///
        /// Notified when the day changes, for what is shown relative to today.
        #[property(get)]
        pub(super) today: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SystemSettings {
        const NAME: &'static str = "SystemSettings";
        type Type = super::SystemSettings;
        type Class = SystemSettingsClass;
    }

    #[glib::derived_properties]
    impl ObjectImpl for SystemSettings {
        fn constructed(&self) {
            self.parent_constructed();

            self.obj().update_today();

            let obj_weak = self.obj().downgrade();
            glib::timeout_add_seconds_local(DATE_CHECK_SECONDS, move || {
                let Some(obj) = obj_weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                obj.update_today();
                glib::ControlFlow::Continue
            });
        }
    }
}

glib::wrapper! {
    /// A sublassable API to access system settings.
    pub struct SystemSettings(ObjectSubclass<imp::SystemSettings>);
}

impl SystemSettings {
    pub fn new() -> Self {
        #[cfg(target_os = "linux")]
        let obj = linux::LinuxSystemSettings::new().upcast();

        #[cfg(not(target_os = "linux"))]
        let obj = glib::Object::new();

        obj
    }

    /// Set the clock format setting.
    fn set_clock_format(&self, clock_format: ClockFormat) {
        if self.clock_format() == clock_format {
            return;
        }

        self.imp().clock_format.set(clock_format);
        self.notify_clock_format();
    }

    /// Update the local date.
    fn update_today(&self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let Some(today) = changed_date(self.today(), &now) else {
            return;
        };

        self.imp().today.set(today);
        self.notify_today();
    }
}

impl Default for SystemSettings {
    fn default() -> Self {
        Self::new()
    }
}

/// Public trait that must be implemented for everything that derives from
/// `SystemSettings`.
pub trait SystemSettingsImpl: ObjectImpl {}

unsafe impl<T> IsSubclassable<T> for SystemSettings
where
    T: SystemSettingsImpl,
    T::Type: IsA<SystemSettings>,
{
}

#[cfg(test)]
mod tests {
    use gtk::glib;

    use super::{changed_date, date_of};

    #[test]
    fn the_date_changes_at_midnight() {
        let at = |year, month, day, hour, minute| {
            glib::DateTime::from_utc(year, month, day, hour, minute, 0.0).expect("valid date")
        };
        let date = date_of(&at(2026, 12, 30, 14, 5));

        assert_eq!(changed_date(date, &at(2026, 12, 30, 23, 59)), None);
        assert_eq!(
            changed_date(date, &at(2026, 12, 31, 0, 0)),
            Some(20_261_231)
        );
        // Days can pass while the system is suspended.
        assert_eq!(
            changed_date(date, &at(2027, 1, 30, 14, 5)),
            Some(20_270_130)
        );
    }
}
