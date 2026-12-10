//! Conditional pins (`weaken_pin`): a pin held on behalf of an object must not keep that object alive by itself.
use super::*;

/// An allocation whose first word points at `owner`: the closure environment of a callback of `owner`'s wrapper.
fn context_of(owner: usize) -> usize {
    let context = thaw_arena_alloc(16, 8) as usize;
    unsafe { (context as *mut usize).write(owner) };
    context
}

#[test]
fn a_conditional_pin_alone_does_not_keep_its_owner_alive() {
    std::thread::spawn(|| {
        thaw_arena_enable_tracing();
        let owner = thaw_arena_alloc(16, 8) as usize;
        let context = context_of(owner);
        let owner_pin = ArenaRoot::new(owner);
        let context_pin = ArenaRoot::new(context);
        assert!(weaken_pin(context, &[owner]));
        // the owner is live by its own pin: the conditional pin counts, both survive
        thaw_arena_reset();
        assert!(!was_reclaimed(owner) && !was_reclaimed(context));
        // without the owner's pin only the context's words would reach it: both go
        drop(owner_pin);
        thaw_arena_reset();
        assert!(was_reclaimed(owner) && was_reclaimed(context));
        drop(context_pin);
    })
    .join()
    .unwrap();
}

#[test]
fn a_strengthened_pin_is_unconditional_again() {
    std::thread::spawn(|| {
        thaw_arena_enable_tracing();
        let owner = thaw_arena_alloc(16, 8) as usize;
        let context = context_of(owner);
        let owner_pin = ArenaRoot::new(owner);
        let context_pin = ArenaRoot::new(context);
        assert!(weaken_pin(context, &[owner]));
        strengthen_pins(owner);
        drop(owner_pin);
        thaw_arena_reset();
        assert!(
            !was_reclaimed(owner) && !was_reclaimed(context),
            "the context's pin is a root again and its word keeps the owner"
        );
        drop(context_pin);
        thaw_arena_reset();
        assert!(was_reclaimed(owner) && was_reclaimed(context));
    })
    .join()
    .unwrap();
}

#[test]
fn a_pin_that_mentions_no_owner_stays_unconditional() {
    std::thread::spawn(|| {
        thaw_arena_enable_tracing();
        let owner = thaw_arena_alloc(16, 8) as usize;
        let unrelated = thaw_arena_alloc(16, 8) as usize;
        let _pin = ArenaRoot::new(unrelated);
        assert!(!weaken_pin(unrelated, &[owner]));
        thaw_arena_reset();
        assert!(!was_reclaimed(unrelated));
    })
    .join()
    .unwrap();
}

#[test]
fn an_owner_kept_by_a_third_party_activates_the_pin_chain() {
    std::thread::spawn(|| {
        thaw_arena_enable_tracing();
        let owner = thaw_arena_alloc(16, 8) as usize;
        let context = context_of(owner);
        // a second-level object only the context points at
        let inner = thaw_arena_alloc(16, 8) as usize;
        unsafe { ((context + 8) as *mut usize).write(inner) };
        let context_pin = ArenaRoot::new(context);
        assert!(weaken_pin(context, &[owner]));
        let owner_pin = ArenaRoot::new(owner);
        thaw_arena_reset();
        assert!(
            !was_reclaimed(inner),
            "a conditional pin that became live keeps what it points at"
        );
        drop(owner_pin);
        drop(context_pin);
    })
    .join()
    .unwrap();
}
