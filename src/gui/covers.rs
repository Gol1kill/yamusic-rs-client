
use crate::images::Images;
use slint::{Image, Model, ModelNotify, ModelTracker};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::rc::{Rc, Weak};

pub(super) struct Cover<T> {
    pub url: String,
    pub px: u32,
    pub set: fn(&mut T, Image),
}

pub(super) struct CoverModel<T> {
    rows: Vec<(T, Vec<Cover<T>>)>,
    images: Images,
    asked: RefCell<HashSet<(usize, usize)>>,
    notify: ModelNotify,
    this: Weak<Self>,
}

const RECENT: usize = 160;

#[derive(Default)]
pub(super) struct Recent(VecDeque<usize>);

impl Recent {
    pub fn touch(&mut self, row: usize) -> Option<usize> {
        self.0.retain(|&r| r != row);
        self.0.push_back(row);
        if self.0.len() > RECENT { self.0.pop_front() } else { None }
    }
}

struct Asked<T> {
    model: Weak<CoverModel<T>>,
    at: (usize, usize),
}

impl<T> Drop for Asked<T> {
    fn drop(&mut self) {
        if let Some(m) = self.model.upgrade() {
            m.asked.borrow_mut().remove(&self.at);
        }
    }
}

impl<T: Clone + 'static> CoverModel<T> {
    pub fn new(images: &Images, rows: Vec<(T, Vec<Cover<T>>)>) -> Rc<CoverModel<T>> {
        Rc::new_cyclic(|this| CoverModel { rows, images: images.clone(), asked: Default::default(), notify: Default::default(), this: this.clone() })
    }

    fn ask(&self, at: (usize, usize), cover: &Cover<T>) -> Option<Image> {
        let image = self.images.cached(&cover.url, cover.px);
        if image.is_some() || !self.asked.borrow_mut().insert(at) {
            return image;
        }
        let asked = Asked { model: self.this.clone(), at };
        self.images.get_shown(&cover.url, cover.px, move |_| {
            let (model, row) = (asked.model.upgrade(), asked.at.0);
            drop(asked);
            if let Some(m) = model {
                m.notify.row_changed(row);
            }
        });
        None
    }
}

impl<T: Clone + 'static> Model for CoverModel<T> {
    type Data = T;

    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row_data(&self, row: usize) -> Option<T> {
        let (data, covers) = self.rows.get(row)?;
        let mut data = data.clone();
        for (slot, cover) in covers.iter().enumerate() {
            if let Some(image) = self.ask((row, slot), cover) {
                (cover.set)(&mut data, image);
            }
        }
        Some(data)
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
