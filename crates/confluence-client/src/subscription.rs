//! A subscription: the engine's snapshot, then its event stream.

use std::fs::File;
use std::time::Duration;

use confluence_api::{
    read_envelope, write_frame, Capability, Command, Envelope, Event, Response, State, API_VERSION, MIN_API_VERSION,
};

use crate::{open, ClientError};

/// One subscription connection. Engine death ends it with `Closed` (or an i/o error).
pub struct Subscription {
    file: File,
    capabilities: Vec<Capability>,
}

impl Subscription {
    /// Connects and subscribes: returns the snapshot and the stream.
    pub fn connect(name: &str, timeout: Duration) -> Result<(State, Subscription), ClientError> {
        Self::start(name, timeout, Command::Subscribe)
    }

    /// As [`connect`](Self::connect), with meter frames (`Event::Meters`)
    /// about 60 times a second among the events.
    pub fn connect_with_meters(name: &str, timeout: Duration) -> Result<(State, Subscription), ClientError> {
        Self::start(name, timeout, Command::SubscribeMeters)
    }

    fn start(name: &str, timeout: Duration, subscribe: Command) -> Result<(State, Subscription), ClientError> {
        let mut file = open(name, timeout)?;
        // Introduce ourselves first: the Welcome says what the engine can do,
        // and a front end offers only what it supports.
        let hello = Command::Hello { min_version: MIN_API_VERSION, max_version: API_VERSION };
        write_frame(&mut file, &Envelope::new(1, hello))?;
        let capabilities = match read_envelope::<_, Response>(&mut file)?.map(|e| e.body) {
            Some(Response::Welcome(w)) => w.capabilities,
            Some(Response::Error(e)) => return Err(ClientError::Refused(e)),
            Some(other) => return Err(ClientError::Unexpected(format!("{other:?}"))),
            None => return Err(ClientError::Closed),
        };
        write_frame(&mut file, &Envelope::new(2, subscribe))?;
        match read_envelope::<_, Response>(&mut file)?.map(|e| e.body) {
            Some(Response::Snapshot(state)) => Ok((state, Subscription { file, capabilities })),
            Some(Response::Error(e)) => Err(ClientError::Refused(e)),
            Some(other) => Err(ClientError::Unexpected(format!("{other:?}"))),
            None => Err(ClientError::Closed),
        }
    }

    /// What the engine said it can do, from its Welcome.
    pub fn capabilities(&self) -> &[Capability] {
        &self.capabilities
    }

    /// The next event (blocks).
    pub fn recv(&mut self) -> Result<Event, ClientError> {
        match read_envelope::<_, Response>(&mut self.file)?.map(|e| e.body) {
            Some(Response::Event(e)) => Ok(e),
            Some(other) => Err(ClientError::Unexpected(format!("{other:?}"))),
            None => Err(ClientError::Closed),
        }
    }
}
