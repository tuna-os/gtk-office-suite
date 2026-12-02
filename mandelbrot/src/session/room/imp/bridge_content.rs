//! What bridges add to messages in this room, beyond the message itself
//! (`mandelbrot_bridges::message`).

use mandelbrot_bridges::message::BridgedImage;

use super::Room;
use crate::components::{AvatarData, AvatarImage, AvatarUriSource};

impl Room {
    /// The avatar of a per-message profile (`com.beeper.per_message_profile`)
    /// named `name`, shared by the messages that use it so the image loads
    /// once.
    pub(crate) fn per_message_avatar(&self, name: &str, image: Option<BridgedImage>) -> AvatarData {
        let key = format!(
            "{name}\n{}",
            image.as_ref().map(|i| i.uri().as_str()).unwrap_or_default()
        );
        if let Some(data) = self.per_message_avatars.borrow().get(&key) {
            return data.clone();
        }

        let data = AvatarData::new();
        data.set_display_name(name.to_owned());
        if let Some(session) = self.session.upgrade() {
            data.set_image(image.map(|image| match image {
                BridgedImage::Plain(uri) => {
                    AvatarImage::new(&session, AvatarUriSource::User, Some(uri), None)
                }
                BridgedImage::Encrypted(file) => {
                    AvatarImage::new_encrypted(&session, AvatarUriSource::User, *file)
                }
            }));
        }
        self.per_message_avatars
            .borrow_mut()
            .insert(key, data.clone());
        data
    }
}
