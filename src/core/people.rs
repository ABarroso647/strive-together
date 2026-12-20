use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct People {
    people: HashMap<u64, Person>,
}

#[derive(Debug, Clone)]
pub struct Person {
    pub name: String,
    pub avatar_png: Option<Vec<u8>>,
}

impl People {
    pub fn insert(&mut self, user_id: u64, person: Person) {
        self.people.insert(user_id, person);
    }

    pub fn name(&self, user_id: u64) -> String {
        self.people
            .get(&user_id)
            .map(|person| person.name.clone())
            .unwrap_or_else(|| format!("User {}", user_id))
    }

    pub fn avatar_png(&self, user_id: u64) -> Option<&[u8]> {
        self.people
            .get(&user_id)
            .and_then(|person| person.avatar_png.as_deref())
    }
}
