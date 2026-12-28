//! Speech models that leave memory while nobody is talking.
//!
//! Silero and Smart Turn hold about 47 MB of the core's 50 MB, and the mic is closed almost all
//! day. [`Resting`] drops a model on [`rest`](Vad::rest) and loads it again on
//! [`wake`](Vad::wake), or on the next call when nobody woke it first.

use crate::{EarsError, TurnModel, Vad};

type Load<T> = Box<dyn Fn() -> Result<T, EarsError> + Send>;

/// A model that can be dropped and loaded again.
pub struct Resting<T> {
    load: Load<T>,
    model: Option<T>,
}

impl<T> Resting<T> {
    /// Loads the model now, so a missing or broken file is known at the start.
    pub fn load(
        load: impl Fn() -> Result<T, EarsError> + Send + 'static,
    ) -> Result<Self, EarsError> {
        let model = Some(load()?);
        Ok(Self {
            load: Box::new(load),
            model,
        })
    }

    fn awake(&mut self) -> Result<&mut T, EarsError> {
        let model = match self.model.take() {
            Some(model) => model,
            None => (self.load)()?,
        };
        Ok(self.model.insert(model))
    }
}

impl<T: Vad> Vad for Resting<T> {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, EarsError> {
        self.awake()?.prob(frame)
    }

    /// A model that comes back starts with no streaming state, so a resting one needs no reset.
    fn reset(&mut self) {
        if let Some(model) = &mut self.model {
            model.reset();
        }
    }

    fn wake(&mut self) -> Result<(), EarsError> {
        self.awake().map(drop)
    }

    fn rest(&mut self) {
        self.model = None;
    }
}

impl<T: TurnModel> TurnModel for Resting<T> {
    fn end_prob(&mut self, audio: &[f32]) -> Result<f32, EarsError> {
        self.awake()?.end_prob(audio)
    }

    fn wake(&mut self) -> Result<(), EarsError> {
        self.awake().map(drop)
    }

    fn rest(&mut self) {
        self.model = None;
    }
}
