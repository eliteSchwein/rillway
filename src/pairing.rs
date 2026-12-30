//! Pairs a Bluetooth device and passes the questions about its code on to the user.
//!
//! BlueZ asks the agent of the connection that started the pairing. It is not made the default
//! one, so that other devices cannot ask for anything.

use std::{io, time::Duration};

use async_channel::{Receiver, Sender};
use zbus::{ObjectPath, OwnedObjectPath, block_on, connection::Builder};

use crate::{bluetooth, bus};

const PATH: &str = "/org/rillway/PairingAgent";
/// BlueZ itself waits for a minute for each answer.
const TIMEOUT: Duration = Duration::from_secs(120);
const PASSKEY_LENGTH: usize = 6;
const PIN_LENGTH: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Question {
    pub(crate) device: OwnedObjectPath,
    pub(crate) kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kind {
    /// Whether the device shows the same code.
    Compare(String),
    /// Has to be typed on the device. Needs no answer.
    Show(String),
    /// The code of the device, which has up to six digits.
    EnterPasskey,
    /// The code of an old device, which can also contain letters.
    EnterPin,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Answer {
    Same,
    Code(String),
}

/// Contains the question, because it can be outdated by the time that the user answers.
pub(crate) type Answers = Sender<(Question, Answer)>;

impl Kind {
    /// Leaves out what a code cannot contain.
    pub(crate) fn clean(&self, code: &str) -> String {
        let is_passkey = *self == Self::EnterPasskey;
        code.chars()
            .filter(|character| {
                if is_passkey {
                    character.is_ascii_digit()
                } else {
                    character.is_ascii_graphic()
                }
            })
            .take(if is_passkey {
                PASSKEY_LENGTH
            } else {
                PIN_LENGTH
            })
            .collect()
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
}

pub(crate) struct Agent {
    device: OwnedObjectPath,
    /// Receives `None` when the last question does not matter anymore.
    ask: Box<dyn Fn(Option<Question>) + Send + Sync>,
    answers: Receiver<(Question, Answer)>,
}

impl Agent {
    /// Dropping the sender refuses all questions.
    pub(crate) fn new(
        device: OwnedObjectPath,
        ask: impl Fn(Option<Question>) + Send + Sync + 'static,
    ) -> (Self, Answers) {
        let (sender, answers) = async_channel::unbounded();
        let agent = Self {
            device,
            ask: Box::new(ask),
            answers,
        };
        (agent, sender)
    }

    fn check(&self, device: &OwnedObjectPath) -> Result<(), Refusal> {
        if *device == self.device {
            Ok(())
        } else {
            Err(Refusal::Rejected("not the chosen device".into()))
        }
    }

    fn show(&self, device: OwnedObjectPath, code: String) -> Result<(), Refusal> {
        self.check(&device)?;
        let kind = Kind::Show(code);
        (self.ask)(Some(Question { device, kind }));
        Ok(())
    }

    async fn answer(&self, device: OwnedObjectPath, kind: Kind) -> Result<Answer, Refusal> {
        self.check(&device)?;
        let question = Question { device, kind };
        (self.ask)(Some(question.clone()));
        while let Ok((answered, answer)) = self.answers.recv().await {
            if answered == question {
                return Ok(answer);
            }
        }
        Err(Refusal::Rejected("cancelled by the user".into()))
    }

    async fn code(&self, device: OwnedObjectPath, kind: Kind) -> Result<String, Refusal> {
        match self.answer(device, kind).await? {
            Answer::Code(code) => Ok(code),
            Answer::Same => Err(Refusal::Rejected("no code".into())),
        }
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn request_pin_code(&self, device: OwnedObjectPath) -> Result<String, Refusal> {
        self.code(device, Kind::EnterPin).await
    }

    async fn request_passkey(&self, device: OwnedObjectPath) -> Result<u32, Refusal> {
        let code = self.code(device, Kind::EnterPasskey).await?;
        code.parse()
            .map_err(|_| Refusal::Rejected("not a number".into()))
    }

    fn display_pin_code(&self, device: OwnedObjectPath, code: String) -> Result<(), Refusal> {
        self.show(device, code)
    }

    /// Also called for every digit that was typed.
    fn display_passkey(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
        _entered: u16,
    ) -> Result<(), Refusal> {
        self.show(device, format!("{passkey:06}"))
    }

    async fn request_confirmation(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> Result<(), Refusal> {
        let kind = Kind::Compare(format!("{passkey:06}"));
        self.answer(device, kind).await.map(drop)
    }

    /// For devices without a code. The click on the device already was the permission.
    fn request_authorization(&self, device: OwnedObjectPath) -> Result<(), Refusal> {
        self.check(&device)
    }

    fn authorize_service(&self, device: OwnedObjectPath, _service: &str) -> Result<(), Refusal> {
        self.check(&device)
    }

    fn cancel(&self) {
        (self.ask)(None);
    }

    fn release(&self) {}
}

/// Waits until the device is paired and connected. The agent ends with the connection.
pub(crate) fn pair(agent: Agent) -> io::Result<()> {
    let device = agent.device.clone();
    let builder = Builder::system().method_timeout(TIMEOUT);
    let connection = block_on(builder.serve_at(PATH, agent).build()).map_err(io::Error::other)?;
    let agent = ObjectPath::from_static_str(PATH).map_err(io::Error::other)?;
    bus::call::<()>(
        &connection,
        bluetooth::SERVICE,
        &ObjectPath::from_static_str_unchecked("/org/bluez"),
        "org.bluez.AgentManager1",
        "RegisterAgent",
        &(agent, "KeyboardDisplay"),
    )
    .map_err(io::Error::other)?;
    bluetooth::pair(&connection, &device)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn path(path: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(path).expect("a valid path")
    }

    fn agent() -> (Agent, Answers, mpsc::Receiver<Option<Question>>) {
        let (sender, questions) = mpsc::channel();
        let (agent, answers) = Agent::new(path("/pad"), move |question| {
            let _ = sender.send(question);
        });
        (agent, answers, questions)
    }

    #[test]
    fn codes_are_compared_shown_and_entered() -> Result<(), Box<dyn std::error::Error>> {
        let (agent, answers, questions) = agent();
        let question = |kind| Question {
            device: path("/pad"),
            kind,
        };
        let compare = question(Kind::Compare("001234".into()));
        // The answer to an earlier question does not count.
        answers.try_send((question(Kind::Compare("999999".into())), Answer::Same))?;
        answers.try_send((compare.clone(), Answer::Same))?;
        block_on(agent.request_confirmation(path("/pad"), 1234))?;
        assert_eq!(questions.try_recv()?, Some(compare));
        assert!(answers.is_empty());

        let code = |code: &str| Answer::Code(code.into());
        answers.try_send((question(Kind::EnterPasskey), code("000042")))?;
        assert_eq!(block_on(agent.request_passkey(path("/pad")))?, 42);
        answers.try_send((question(Kind::EnterPin), code("00a")))?;
        assert_eq!(block_on(agent.request_pin_code(path("/pad")))?, "00a");
        questions.try_iter().for_each(drop);

        agent.display_passkey(path("/pad"), 7, 0)?;
        let shown = question(Kind::Show("000007".into()));
        assert_eq!(questions.try_recv()?, Some(shown));
        agent.cancel();
        assert_eq!(questions.try_recv()?, None);
        Ok(())
    }

    #[test]
    fn other_devices_and_cancelled_questions_are_refused() {
        let (agent, answers, questions) = agent();
        assert!(agent.request_authorization(path("/pad")).is_ok());
        assert!(agent.request_authorization(path("/other")).is_err());
        assert!(agent.authorize_service(path("/other"), "").is_err());
        assert!(agent.display_passkey(path("/other"), 1, 0).is_err());
        assert!(block_on(agent.request_confirmation(path("/other"), 1)).is_err());
        assert_eq!(questions.try_iter().count(), 0);
        drop(answers);
        assert!(block_on(agent.request_confirmation(path("/pad"), 1)).is_err());
        assert!(block_on(agent.request_pin_code(path("/pad"))).is_err());
    }

    #[test]
    fn codes_only_contain_what_is_possible() {
        assert_eq!(Kind::EnterPasskey.clean("12 a345678"), "123456");
        assert_eq!(Kind::EnterPin.clean("a b\n1ä"), "ab1");
        assert_eq!(Kind::EnterPin.clean(&"1".repeat(20)).len(), 16);
    }
}
