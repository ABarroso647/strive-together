mod people;
mod season;
mod week;

use super::Scenario;

pub(super) fn all() -> Vec<Scenario> {
    vec![week::scenario(), season::end(), season::new()]
}
