//! A mutual exclusion lock over the data it guards (an SRWLOCK: waiting
//! threads sleep). Never held while calling back into the program.

use core::cell::UnsafeCell;

use crate::sys::{AcquireSRWLockExclusive, ReleaseSRWLockExclusive};

pub struct Lock<T> {
    srw: UnsafeCell<usize>,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Lock<T> {}
unsafe impl<T: Send> Send for Lock<T> {}

pub struct Guard<'a, T>(&'a Lock<T>);

impl<T> Lock<T> {
    pub const fn new(value: T) -> Self {
        Lock { srw: UnsafeCell::new(0), value: UnsafeCell::new(value) }
    }
    pub fn lock(&self) -> Guard<'_, T> {
        unsafe { AcquireSRWLockExclusive(self.srw.get()) };
        Guard(self)
    }
}

impl<T> core::ops::Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.value.get() }
    }
}

impl<T> core::ops::DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        unsafe { ReleaseSRWLockExclusive(self.0.srw.get()) };
    }
}
