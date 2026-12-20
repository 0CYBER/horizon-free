//! Food component listener: consumption sounds, stored hunger and burp ordering.
use crate::food::FoodData;
use horizon_core::random::RandomSource;
#[derive(Clone, Copy, Debug)]
pub struct FoodProperties {
    pub nutrition: i32,
    pub saturation: f32,
    pub can_always_eat: bool,
}
impl PartialEq for FoodProperties {
    fn eq(&self, other: &Self) -> bool {
        let bits = |f: f32| if f.is_nan() { 0x7fc00000 } else { f.to_bits() };
        self.nutrition == other.nutrition
            && bits(self.saturation) == bits(other.saturation)
            && self.can_always_eat == other.can_always_eat
    }
}
pub trait FoodConsumptionWorld {
    type Error;
    type Level: Copy;
    type Sound: Clone;
    type Random: Copy;
    type Source: RandomSource;
    fn get_random(&mut self) -> Result<Self::Random, Self::Error>;
    fn random_source(&mut self, random: Self::Random) -> &mut Self::Source;
    fn is_player(&self) -> bool;
    /// The virtual player getter may change which stored FoodData is returned.
    fn food_data(&mut self) -> Result<&mut FoodData, Self::Error>;
    /// 26.4 `Entity.playSound`: at the actor, not a level sound call.
    fn play_sound(
        &mut self,
        sound: Self::Sound,
        volume: f32,
        pitch: f32,
    ) -> Result<(), Self::Error>;
}
impl FoodProperties {
    pub fn on_consume<W: FoodConsumptionWorld>(
        &self,
        world: &mut W,
        _level: W::Level,
        consume_sound: Option<W::Sound>,
        burp_sound: W::Sound,
    ) -> Result<(), W::Error> {
        let random = world.get_random()?;
        if let Some(sound) = consume_sound {
            let pitch = world.random_source(random).triangle_float(1.0, 0.4);
            world.play_sound(sound, 1.0, pitch)?;
        }
        if world.is_player() {
            world
                .food_data()?
                .eat_properties(self.nutrition, self.saturation);
            let pitch = 0.9f32 + world.random_source(random).next_float() * (1.0f32 - 0.9f32);
            world.play_sound(burp_sound, 0.5, pitch)?;
        }
        Ok(())
    }
}
