# Conversation view and room list

Status: implemented, except where the last section says otherwise.

This compares the main window with other chat applications, and records what
was changed because of it. It was reviewed on 2026-12-22 with a populated
account, in a wide window (1100 px) and in a narrow one (400 px).

## What other applications do

Taken from their screenshots on Flathub.

| | Room list | Composer | Files |
|---|---|---|---|
| **Flare** (Signal, GNOME) | Name and time, then the last message | "Message" hint, emoji button in the entry | |
| **Dino** (XMPP, GNOME) | Name and time, then the last message | Attach, emoji and encryption in the entry | Card |
| **Polari** (IRC, GNOME) | Name only | Emoji button in the entry | |
| **NeoChat** (Matrix) | Name, then the last message | "Send a message…" hint | |
| **Nheko** (Matrix) | Name and time, then the last message | Hint | |
| **Telegram** | Name and time, then the last message | "Write a message…" hint | Card with icon, name and size |
| **Delta Chat** | Name and time, then the last message | "Write a message" hint | |

## What was changed

* **Composer.** It had no hint, and five buttons left less than half of a
  narrow window for the text. The emoji button is now in the entry, and
  recording and sending share one place: recording is offered while there is
  nothing to send.
* **Files** are cards with the size of the file. They were a name next to a
  button.
* **The sidebar** is wider, so that most room names fit.
* **Read receipts** are smaller, and share a line with the reactions. Before,
  they added an empty line to almost every message.
* **Your own reactions** use the accent color. They were a darker gray, which
  was hard to tell from the others.
* **The thread panel** no longer opens by itself, empty, when a narrow window
  becomes wide.
* **The empty view** no longer tells people who have rooms to join one.

## What was kept

* **No message bubbles.** Mandelbrot is for large groups, where a flat list
  shows more messages. Dino, Polari and Nheko do the same.
* **One color for sender names.** The HIG asks for color to carry meaning, and
  avatars already tell people apart.

## Open

* **The last message in the room list** is the largest remaining difference:
  of the applications above, only Polari does not show it. #1967 tracks it.
