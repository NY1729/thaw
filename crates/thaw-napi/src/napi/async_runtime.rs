#[no_mangle]
pub unsafe extern "C" fn napi_open_handle_scope(env: NapiEnv, out: *mut *mut c_void) -> NapiStatus {
    open_handle_scope(env, out, HandleScopeKind::Normal)
}
#[no_mangle]
pub unsafe extern "C" fn napi_close_handle_scope(env: NapiEnv, scope: *mut c_void) -> NapiStatus {
    close_handle_scope(env, scope, HandleScopeKind::Normal)
}

#[no_mangle]
pub unsafe extern "C" fn napi_open_callback_scope(
    env: NapiEnv,
    resource: NapiValue,
    context: *mut c_void,
    out: *mut *mut c_void,
) -> NapiStatus {
    if context.is_null()
        || async_context_mut(env, context).is_err()
        || (!resource.is_null() && !value_belongs_to_environment(env, resource))
    {
        return record_status(env, NAPI_INVALID_ARG);
    }
    let status = open_handle_scope(env, out, HandleScopeKind::Callback);
    record_status(env, status)
}

#[no_mangle]
pub unsafe extern "C" fn napi_close_callback_scope(env: NapiEnv, scope: *mut c_void) -> NapiStatus {
    close_handle_scope(env, scope, HandleScopeKind::Callback)
}

#[no_mangle]
pub unsafe extern "C" fn napi_async_init(
    env: NapiEnv,
    resource: NapiValue,
    resource_name: NapiValue,
    out: *mut *mut c_void,
) -> NapiStatus {
    if out.is_null()
        || resource_name.is_null()
        || !value_belongs_to_environment(env, resource_name)
        || (!resource.is_null() && !value_belongs_to_environment(env, resource))
    {
        return record_status(env, NAPI_INVALID_ARG);
    }
    let Ok(env_ref) = env_mut(env) else {
        return NAPI_INVALID_ARG;
    };
    let name = match value_ref(resource_name) {
        Ok(Value::String(name)) => name.clone(),
        _ => return record_status(env, NAPI_STRING_EXPECTED),
    };
    let mut context = Box::new(AsyncContext {
        env: env as usize,
        resource,
        resource_name: name,
        destroyed: false,
    });
    let context_ptr = (&mut *context) as *mut AsyncContext;
    env_ref.async_contexts.push(context);
    *out = context_ptr.cast();
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_async_destroy(env: NapiEnv, context: *mut c_void) -> NapiStatus {
    let Ok(context) = async_context_mut(env, context) else {
        return record_status(env, NAPI_INVALID_ARG);
    };
    let _ = (context.resource, &context.resource_name);
    context.destroyed = true;
    sweep_pending_scope_values(env);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_threadsafe_function(
    env: NapiEnv,
    function: NapiValue,
    async_resource: NapiValue,
    async_resource_name: NapiValue,
    max_queue_size: usize,
    initial_thread_count: usize,
    thread_finalize_data: *mut c_void,
    thread_finalize_callback: Option<NapiFinalize>,
    context: *mut c_void,
    call_js_callback: Option<NapiThreadsafeFunctionCallJs>,
    result: *mut *mut ThreadsafeFunction,
) -> NapiStatus {
    if env.is_null() || (*env).owner != std::thread::current().id() {
        return NAPI_INVALID_ARG;
    }
    if result.is_null()
        || initial_thread_count == 0
        || (function.is_null() && call_js_callback.is_none())
        || (!function.is_null() && !value_belongs_to_environment(env, function))
        || (!async_resource.is_null() && !value_belongs_to_environment(env, async_resource))
        || (!async_resource_name.is_null()
            && !value_belongs_to_environment(env, async_resource_name))
    {
        return record_status(env, NAPI_INVALID_ARG);
    }
    if env.as_ref().is_some_and(|env| env.finalizing || env.finalized) {
        return record_status(env, NAPI_CLOSING);
    }
    if !function.is_null() && !matches!(value_ref(function), Ok(Value::Function(_))) {
        return record_status(env, NAPI_INVALID_ARG);
    }
    if !async_resource_name.is_null()
        && !matches!(value_ref(async_resource_name), Ok(Value::String(_)))
    {
        return record_status(env, NAPI_STRING_EXPECTED);
    }
    let mut threadsafe = Box::new(ThreadsafeFunction {
        env: env as usize,
        function: function as usize,
        context: context as usize,
        call_js: call_js_callback,
        finalize_data: thread_finalize_data as usize,
        finalize: thread_finalize_callback,
        max_queue_size,
        creator: std::thread::current().id(),
        referenced: AtomicBool::new(true),
        state: Mutex::new(ThreadsafeState {
            queue: VecDeque::new(),
            thread_count: initial_thread_count,
            closing: false,
            aborting: false,
            scheduled: false,
            callbacks_in_flight: 0,
            finalized: false,
            finalizer_completed: false,
            live_released: false,
        }),
        space_available: Condvar::new(),
    });
    ACTIVE_THREADSAFE_FUNCTIONS.fetch_add(1, Ordering::AcqRel);
    UNFINALIZED_THREADSAFE_FUNCTIONS.fetch_add(1, Ordering::AcqRel);
    LIVE_THREADSAFE_FUNCTIONS.fetch_add(1, Ordering::AcqRel);
    let threadsafe_ptr = (&mut *threadsafe) as *mut ThreadsafeFunction;
    threadsafe_functions()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(threadsafe);
    if napi_trace_enabled() {
        eprintln!(
            "[thaw-napi-trace] create_tsfn tsfn={threadsafe_ptr:p} creator={:?} initial_thread_count={initial_thread_count} referenced=true",
            std::thread::current().id()
        );
    }
    *result = threadsafe_ptr;
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_threadsafe_function_context(
    function: *mut ThreadsafeFunction,
    result: *mut *mut c_void,
) -> NapiStatus {
    let Ok(function) = threadsafe_function_ref(function) else {
        return NAPI_INVALID_ARG;
    };
    let Some(result) = result.as_mut() else {
        return record_threadsafe_status(function, NAPI_INVALID_ARG);
    };
    *result = function.context as *mut c_void;
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_call_threadsafe_function(
    function: *mut ThreadsafeFunction,
    data: *mut c_void,
    mode: i32,
) -> NapiStatus {
    let Ok(function_ref) = threadsafe_function_ref(function) else {
        return NAPI_INVALID_ARG;
    };
    if mode != 0 && mode != 1 {
        return record_threadsafe_status(function_ref, NAPI_INVALID_ARG);
    }
    let mut state = function_ref
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if napi_trace_enabled() {
        eprintln!(
            "[thaw-napi-trace] call_tsfn tsfn={function:p} mode={mode} closing={} thread_count={} queue={} finalized={} thread={:?}",
            state.closing, state.thread_count, state.queue.len(), state.finalized,
            std::thread::current().id()
        );
    }
    loop {
        if state.closing {
            // A producer receiving napi_closing is done with its acquisition.
            if state.thread_count > 0 {
                state.thread_count -= 1;
                if state.thread_count == 0 && !state.finalized {
                    schedule_threadsafe(function, &mut state);
                }
            }
            let retire = retire_threadsafe_if_ready(&mut state);
            let status = record_threadsafe_status(function_ref, NAPI_CLOSING);
            drop(state);
            if retire {
                LIVE_THREADSAFE_FUNCTIONS.fetch_sub(1, Ordering::AcqRel);
            }
            return status;
        }
        if function_ref.max_queue_size == 0 || state.queue.len() < function_ref.max_queue_size {
            break;
        }
        if mode == 0 {
            return record_threadsafe_status(function_ref, NAPI_QUEUE_FULL);
        }
        if std::thread::current().id() == function_ref.creator {
            return record_threadsafe_status(function_ref, NAPI_WOULD_DEADLOCK);
        }
        state = function_ref
            .space_available
            .wait(state)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    state.queue.push_back(data as usize);
    schedule_threadsafe(function, &mut state);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_release_threadsafe_function(
    function: *mut ThreadsafeFunction,
    mode: i32,
) -> NapiStatus {
    let Ok(function_ref) = threadsafe_function_ref(function) else {
        return NAPI_INVALID_ARG;
    };
    if mode != 0 && mode != 1 {
        return record_threadsafe_status(function_ref, NAPI_INVALID_ARG);
    }
    let mut state = function_ref
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if napi_trace_enabled() {
        eprintln!(
            "[thaw-napi-trace] release_tsfn tsfn={function:p} mode={mode} before: thread_count={} closing={} finalized={} queue={} thread={:?}",
            state.thread_count, state.closing, state.finalized, state.queue.len(),
            std::thread::current().id()
        );
    }
    if state.thread_count == 0 {
        return record_threadsafe_status(function_ref, NAPI_CLOSING);
    }
    state.thread_count -= 1;
    if mode == 1 {
        state.closing = true;
        state.aborting = true;
    } else if state.thread_count == 0 {
        state.closing = true;
    }
    function_ref.space_available.notify_all();
    if state.closing && !state.finalized {
        schedule_threadsafe(function, &mut state);
    }
    if napi_trace_enabled() {
        eprintln!(
            "[thaw-napi-trace] release_tsfn tsfn={function:p} after: thread_count={} closing={} scheduled={} queue={} callbacks_in_flight={}",
            state.thread_count, state.closing, state.scheduled, state.queue.len(),
            state.callbacks_in_flight
        );
    }
    let retire = retire_threadsafe_if_ready(&mut state);
    drop(state);
    if retire {
        LIVE_THREADSAFE_FUNCTIONS.fetch_sub(1, Ordering::AcqRel);
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_acquire_threadsafe_function(
    function: *mut ThreadsafeFunction,
) -> NapiStatus {
    let Ok(function_ref) = threadsafe_function_ref(function) else {
        return NAPI_INVALID_ARG;
    };
    let mut state = function_ref
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.closing {
        return record_threadsafe_status(function_ref, NAPI_CLOSING);
    }
    state.thread_count = state.thread_count.saturating_add(1);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_ref_threadsafe_function(
    env: NapiEnv,
    function: *mut ThreadsafeFunction,
) -> NapiStatus {
    let Ok(function) = threadsafe_function_ref(function) else {
        return NAPI_INVALID_ARG;
    };
    if env.is_null() || function.env != env as usize {
        return record_status(env, NAPI_INVALID_ARG);
    }
    if function
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .closing
    {
        return record_status(env, NAPI_CLOSING);
    }
    if !function.referenced.swap(true, Ordering::AcqRel) {
        ACTIVE_THREADSAFE_FUNCTIONS.fetch_add(1, Ordering::AcqRel);
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_unref_threadsafe_function(
    env: NapiEnv,
    function: *mut ThreadsafeFunction,
) -> NapiStatus {
    let Ok(function) = threadsafe_function_ref(function) else {
        return NAPI_INVALID_ARG;
    };
    if env.is_null() || function.env != env as usize {
        return record_status(env, NAPI_INVALID_ARG);
    }
    if function
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .closing
    {
        return record_status(env, NAPI_CLOSING);
    }
    if function.referenced.swap(false, Ordering::AcqRel) {
        ACTIVE_THREADSAFE_FUNCTIONS.fetch_sub(1, Ordering::AcqRel);
    }
    NAPI_OK
}
#[no_mangle]
pub unsafe extern "C" fn napi_open_escapable_handle_scope(
    env: NapiEnv,
    out: *mut *mut c_void,
) -> NapiStatus {
    open_handle_scope(env, out, HandleScopeKind::Escapable)
}
#[no_mangle]
pub unsafe extern "C" fn napi_close_escapable_handle_scope(
    env: NapiEnv,
    scope: *mut c_void,
) -> NapiStatus {
    close_handle_scope(env, scope, HandleScopeKind::Escapable)
}
#[no_mangle]
pub unsafe extern "C" fn napi_escape_handle(
    env: NapiEnv,
    scope: *mut c_void,
    value: NapiValue,
    out: *mut NapiValue,
) -> NapiStatus {
    if value.is_null() || out.is_null() || !value_belongs_to_environment(env, value) {
        return record_status(env, NAPI_INVALID_ARG);
    }
    let Ok(env_ref) = env_mut(env) else {
        return NAPI_INVALID_ARG;
    };
    let scope_ptr = scope.cast::<HandleScope>();
    let Some(scope_ref) = env_ref
        .handle_scopes
        .iter_mut()
        .find(|candidate| std::ptr::eq(candidate.as_ref(), scope_ptr))
    else {
        return record_status(env, NAPI_INVALID_ARG);
    };
    if scope_ref.closed
        || scope_ref.kind != HandleScopeKind::Escapable
        || env_ref.active_handle_scopes.last().copied() != Some(scope_ptr)
    {
        return record_status(env, NAPI_HANDLE_SCOPE_MISMATCH);
    }
    if scope_ref.escaped {
        return record_status(env, NAPI_ESCAPE_CALLED_TWICE);
    }
    scope_ref.escaped = true;
    scope_ref.escaped_value = env_ref.value_generations
        .get(&(value as usize)).copied().map(|generation| (value, generation));
    *out = value;
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_promise(
    env: NapiEnv,
    deferred: *mut *mut Deferred,
    promise: *mut NapiValue,
) -> NapiStatus {
    if deferred.is_null() || promise.is_null() {
        return record_status(env, NAPI_INVALID_ARG);
    }
    let Ok(env_ref) = env_mut(env) else {
        return NAPI_INVALID_ARG;
    };
    let state = Rc::new(RefCell::new(PromiseState::Pending));
    *promise = env_ref.alloc(Value::Promise(Rc::clone(&state)));
    let mut deferred_handle = Box::new(Deferred {
        env: env as usize,
        state,
    });
    let deferred_ptr = (&mut *deferred_handle) as *mut Deferred;
    env_ref.deferreds.push(deferred_handle);
    *deferred = deferred_ptr;
    NAPI_OK
}

unsafe fn settle_deferred(
    env: NapiEnv,
    deferred: *mut Deferred,
    value: NapiValue,
    rejected: bool,
) -> NapiStatus {
    if !value_belongs_to_environment(env, value) {
        return NAPI_INVALID_ARG;
    }
    let Ok(env_ref) = env_mut(env) else {
        return NAPI_INVALID_ARG;
    };
    let Some(deferred_ref) = env_ref
        .deferreds
        .iter_mut()
        .find(|candidate| std::ptr::eq(candidate.as_ref(), deferred))
    else {
        return record_status(env, NAPI_INVALID_ARG);
    };
    if deferred_ref.env != env as usize {
        return record_status(env, NAPI_INVALID_ARG);
    }
    let mut state = deferred_ref.state.borrow_mut();
    if !matches!(*state, PromiseState::Pending) {
        return record_status(env, NAPI_GENERIC_FAILURE);
    }
    *state = if rejected {
        PromiseState::Rejected(value)
    } else {
        PromiseState::Resolved(value)
    };
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_resolve_deferred(
    env: NapiEnv,
    deferred: *mut Deferred,
    value: NapiValue,
) -> NapiStatus {
    settle_deferred(env, deferred, value, false)
}

#[no_mangle]
pub unsafe extern "C" fn napi_reject_deferred(
    env: NapiEnv,
    deferred: *mut Deferred,
    value: NapiValue,
) -> NapiStatus {
    settle_deferred(env, deferred, value, true)
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_async_work(
    env: NapiEnv,
    async_resource: NapiValue,
    async_resource_name: NapiValue,
    execute: Option<NapiAsyncExecuteCallback>,
    complete: Option<NapiAsyncCompleteCallback>,
    data: *mut c_void,
    result: *mut *mut AsyncWork,
) -> NapiStatus {
    if env.is_null() || (*env).owner != std::thread::current().id() {
        return NAPI_INVALID_ARG;
    }
    if execute.is_none()
        || result.is_null()
        || (!async_resource.is_null() && !value_belongs_to_environment(env, async_resource))
        || (!async_resource_name.is_null()
            && !value_belongs_to_environment(env, async_resource_name))
    {
        return record_status(env, NAPI_INVALID_ARG);
    }
    if !async_resource_name.is_null()
        && !matches!(
            value_ref(async_resource_name),
            Ok(Value::String(_) | Value::Undefined)
        )
    {
        return record_status(env, NAPI_STRING_EXPECTED);
    }
    let Ok(env_ref) = env_mut(env) else {
        return NAPI_INVALID_ARG;
    };
    if env_ref.finalizing || env_ref.finalized {
        return record_status(env, NAPI_CLOSING);
    }
    // napi_delete_async_work keeps a deleted item until the next create so
    // stale-pointer calls still report GENERIC_FAILURE; reap them here.
    env_ref
        .async_works
        .retain(|candidate| candidate.state.load(Ordering::Acquire) != ASYNC_DELETED);
    let work = Arc::new(AsyncWork {
        env: env as usize,
        owner: std::thread::current().id(),
        execute: execute.unwrap(),
        complete,
        data: data as usize,
        state: AtomicU8::new(ASYNC_CREATED),
        completion_status: AtomicI32::new(NAPI_OK),
    });
    let work_ptr = Arc::as_ptr(&work).cast_mut();
    env_ref.async_works.push(work);
    *result = work_ptr;
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_queue_async_work(env: NapiEnv, work: *mut AsyncWork) -> NapiStatus {
    if env.is_null() || (*env).owner != std::thread::current().id() {
        return NAPI_INVALID_ARG;
    }
    let Ok(work_ref) = async_work_ref(env, work) else {
        return record_status(env, NAPI_INVALID_ARG);
    };
    if env.as_ref().is_some_and(|env| env.finalizing || env.finalized) {
        return record_status(env, NAPI_CLOSING);
    }
    if work_ref
        .state
        .compare_exchange(
            ASYNC_CREATED,
            ASYNC_QUEUED,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return record_status(env, NAPI_GENERIC_FAILURE);
    }

    let Some(pool) = async_pool() else {
        work_ref.state.store(ASYNC_CREATED, Ordering::Release);
        return record_status(env, NAPI_GENERIC_FAILURE);
    };
    ACTIVE_ASYNC_WORK.fetch_add(1, Ordering::AcqRel);
    // The queue entry owns a strong reference so the worker never touches a
    // work item that its Env already released.
    let queued = (*env)
        .async_works
        .iter()
        .find(|candidate| std::ptr::eq(Arc::as_ptr(candidate), work))
        .map(Arc::clone)
        .expect("async_work_ref validated this work");
    pool.queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push_back(Arc::into_raw(queued) as usize);
    pool.ready.notify_one();
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_cancel_async_work(env: NapiEnv, work: *mut AsyncWork) -> NapiStatus {
    let Ok(work_ref) = async_work_ref(env, work) else {
        return record_status(env, NAPI_INVALID_ARG);
    };
    let Some(pool) = async_pool() else {
        return record_status(env, NAPI_GENERIC_FAILURE);
    };
    let mut queue = pool
        .queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if work_ref.state.load(Ordering::Acquire) != ASYNC_QUEUED {
        return record_status(env, NAPI_GENERIC_FAILURE);
    }
    let Some(position) = queue.iter().position(|queued| *queued == work as usize) else {
        return record_status(env, NAPI_GENERIC_FAILURE);
    };
    if let Some(address) = queue.remove(position) {
        // Release the strong reference the queue entry was holding.
        drop(Arc::from_raw(address as *const AsyncWork));
    }
    work_ref
        .completion_status
        .store(NAPI_CANCELLED, Ordering::Release);
    work_ref
        .state
        .store(ASYNC_COMPLETE_PENDING, Ordering::Release);
    drop(queue);
    ready_events()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push_back(ReadyEvent::AsyncCompletion(work as usize));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_delete_async_work(env: NapiEnv, work: *mut AsyncWork) -> NapiStatus {
    let Ok(work_ref) = async_work_ref(env, work) else {
        return record_status(env, NAPI_INVALID_ARG);
    };
    let state = work_ref.state.load(Ordering::Acquire);
    if state != ASYNC_CREATED && state != ASYNC_COMPLETED {
        return record_status(env, NAPI_GENERIC_FAILURE);
    }
    if work_ref
        .state
        .compare_exchange(state, ASYNC_DELETED, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return record_status(env, NAPI_GENERIC_FAILURE);
    }
    NAPI_OK
}

fn run_one_threadsafe_callback(address: usize) -> bool {
    let function_ptr = address as *mut ThreadsafeFunction;
    let function = unsafe { &*function_ptr };
    let (data, aborting) = {
        let mut state = function
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.scheduled = false;
        let data = state.queue.pop_front();
        if data.is_some() {
            state.callbacks_in_flight += 1;
            function.space_available.notify_one();
        }
        if !state.queue.is_empty() {
            schedule_threadsafe(function_ptr, &mut state);
        }
        (data, state.aborting)
    };

    if let Some(data) = data {
        unsafe {
            if let Some(call_js) = function.call_js {
                if aborting {
                    call_js(
                        ptr::null_mut(),
                        ptr::null_mut(),
                        function.context as *mut c_void,
                        data as *mut c_void,
                    );
                } else {
                    call_js(
                        function.env as NapiEnv,
                        function.function as NapiValue,
                        function.context as *mut c_void,
                        data as *mut c_void,
                    );
                }
            } else if !aborting {
                let env = function.env as NapiEnv;
                let mut undefined = ptr::null_mut();
                if napi_get_undefined(env, &mut undefined) == NAPI_OK {
                    let _ = napi_call_function(
                        env,
                        undefined,
                        function.function as NapiValue,
                        0,
                        ptr::null(),
                        ptr::null_mut(),
                    );
                }
            }
        }
        if !aborting {
            unsafe { capture_shutdown_exception(function.env as NapiEnv) };
        }
    }

    let finalize = {
        let mut state = function
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if data.is_some() {
            state.callbacks_in_flight -= 1;
        }
        if state.closing
            && state.queue.is_empty()
            && state.callbacks_in_flight == 0
            && !state.finalized
        {
            state.finalized = true;
            true
        } else {
            if napi_trace_enabled() && state.closing {
                eprintln!(
                    "[thaw-napi-trace] tsfn_not_finalized tsfn={function_ptr:p} queue={} callbacks_in_flight={} thread_count={} finalized={}",
                    state.queue.len(), state.callbacks_in_flight, state.thread_count, state.finalized
                );
            }
            false
        }
    };
    if finalize {
        if napi_trace_enabled() {
            eprintln!("[thaw-napi-trace] tsfn_finalize tsfn={function_ptr:p} has_finalize_cb={}", function.finalize.is_some());
        }
        if function.referenced.swap(false, Ordering::AcqRel) {
            ACTIVE_THREADSAFE_FUNCTIONS.fetch_sub(1, Ordering::AcqRel);
        }
        if let Some(finalize) = function.finalize {
            unsafe {
                finalize(
                    function.env as NapiEnv,
                    function.finalize_data as *mut c_void,
                    function.context as *mut c_void,
                );
                capture_shutdown_exception(function.env as NapiEnv);
            }
        }
        UNFINALIZED_THREADSAFE_FUNCTIONS.fetch_sub(1, Ordering::AcqRel);
        let retire = {
            let mut state = function
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.finalizer_completed = true;
            retire_threadsafe_if_ready(&mut state)
        };
        if retire {
            LIVE_THREADSAFE_FUNCTIONS.fetch_sub(1, Ordering::AcqRel);
        }
    }
    data.is_some() && !aborting
}

fn run_one_async_completion(work_address: usize) {
    let work = unsafe { &*(work_address as *const AsyncWork) };
    let env = work.env as NapiEnv;
    let data = work.data as *mut c_void;
    let complete = work.complete;
    let status = work.completion_status.load(Ordering::Acquire);
    work.state.store(ASYNC_COMPLETED, Ordering::Release);
    ACTIVE_ASYNC_WORK.fetch_sub(1, Ordering::AcqRel);
    if let Some(complete) = complete {
        unsafe { complete(env, status, data) };
    }
    if let Err(error) = unsafe { take_env_exception(env) } {
        HOST.with(|host| {
            let mut host = host.borrow_mut();
            host.last_error = error.clone();
            host.shutdown_errors.push_back(error);
        });
    }
}

fn drain_posted_finalizers() -> usize {
    let mut completed = 0;
    loop {
        let batches = HOST.with(|host| {
            let mut host = host.borrow_mut();
            let mut batches = Vec::new();
            let mut collect = |envs: &mut Vec<Box<Env>>| {
                for env in envs {
                    if !env.posted_finalizers.is_empty() {
                        batches.push((
                            (&mut **env as NapiEnv) as usize,
                            std::mem::take(&mut env.posted_finalizers),
                        ));
                    }
                }
            };
            collect(&mut host.module_envs);
            collect(&mut host.pending_call_envs);
            batches
        });
        if batches.is_empty() {
            return completed;
        }
        for (env, records) in batches {
            for record in records {
                if let Some(finalize) = record.finalize {
                    unsafe { finalize(env as NapiEnv, record.data, record.hint) };
                    unsafe { capture_shutdown_exception(env as NapiEnv) };
                    completed += 1;
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
unsafe fn poll_uv_loop() -> bool {
    let _dispatch = ForeignCallbackGuard::new();
    type UvRun = unsafe extern "C" fn(*mut c_void, i32) -> i32;
    type UvLoopAlive = unsafe extern "C" fn(*const c_void) -> i32;

    let loops = known_uv_loops();
    if loops.is_empty() { return false; }
    let run = crate::dl::dlsym(crate::dl::RTLD_DEFAULT, c"uv_run".as_ptr());
    let alive = crate::dl::dlsym(crate::dl::RTLD_DEFAULT, c"uv_loop_alive".as_ptr());
    if run.is_null() || alive.is_null() { return true; }
    let run = std::mem::transmute::<*mut c_void, UvRun>(run);
    let alive = std::mem::transmute::<*mut c_void, UvLoopAlive>(alive);
    const UV_RUN_NOWAIT: i32 = 2;
    let mut any_alive = false;
    for event_loop in loops {
        let event_loop = event_loop as *mut c_void;
        run(event_loop, UV_RUN_NOWAIT);
        any_alive |= alive(event_loop) != 0;
    }
    any_alive
}

#[cfg(not(target_os = "linux"))]
unsafe fn poll_uv_loop() -> bool {
    false
}

// uv_loop_alive omits unreferenced active handles. Every still-listed handle
// can retain an addon callback, including one awaiting its uv_close callback.
#[cfg(target_os = "linux")]
unsafe fn uv_loop_has_work(event_loop: *mut c_void) -> bool {
    type UvWalk = unsafe extern "C" fn(
        *mut c_void, unsafe extern "C" fn(*mut c_void, *mut c_void), *mut c_void,
    );
    type UvLoopAlive = unsafe extern "C" fn(*const c_void) -> i32;
    unsafe extern "C" fn count_handle(_: *mut c_void, arg: *mut c_void) {
        *(arg as *mut usize) += 1;
    }
    let walk_symbol = crate::dl::dlsym(crate::dl::RTLD_DEFAULT, c"uv_walk".as_ptr());
    let alive_symbol = crate::dl::dlsym(crate::dl::RTLD_DEFAULT, c"uv_loop_alive".as_ptr());
    if walk_symbol.is_null() || alive_symbol.is_null() { return true; }
    let walk = std::mem::transmute::<*mut c_void, UvWalk>(walk_symbol);
    let alive = std::mem::transmute::<*mut c_void, UvLoopAlive>(alive_symbol);
    let mut count = 0usize;
    walk(event_loop, count_handle, (&mut count as *mut usize).cast());
    // uv_loop_alive also sees active requests not represented by uv_walk.
    count != 0 || alive(event_loop) != 0
}

#[cfg(not(target_os = "linux"))]
unsafe fn uv_loop_has_work(_event_loop: *mut c_void) -> bool { true }

unsafe fn uv_handles_open() -> bool {
    known_uv_loops().into_iter().any(|event_loop| uv_loop_has_work(event_loop as *mut c_void))
}

/// Runs every callback which is ready now without waiting for producers.
#[no_mangle]
pub extern "C" fn thaw_napi_poll_async_work() -> usize {
    let dispatch = ForeignCallbackGuard::new();
    let mut completed = drain_posted_finalizers();
    unsafe {
        poll_uv_loop();
    }
    loop {
        let mut progressed = false;
        loop {
            let event = take_ready_event_for_current_thread();
            let Some(event) = event else { break };
            completed += match event {
                ReadyEvent::ThreadsafeFunction(address) => {
                    usize::from(run_one_threadsafe_callback(address))
                }
                ReadyEvent::AsyncCompletion(address) => {
                    run_one_async_completion(address);
                    1
                }
            };
            progressed = true;
        }
        let finalized = drain_posted_finalizers();
        completed += finalized;
        progressed |= finalized != 0;
        if !progressed {
            break;
        }
    }
    drop(dispatch);
    if !host_threadsafe_state(false)
        && !HOST.with(|host| host.borrow().has_active_async_work())
    {
        retire_owned_envs();
    }
    completed
}

#[cfg(target_os = "linux")]
unsafe fn owner_uv_loops_referenced() -> bool {
    type UvLoopAlive = unsafe extern "C" fn(*const c_void) -> i32;
    let loops = known_uv_loops();
    if loops.is_empty() { return false; }
    let symbol = crate::dl::dlsym(crate::dl::RTLD_DEFAULT, c"uv_loop_alive".as_ptr());
    if symbol.is_null() { return true; }
    let alive = std::mem::transmute::<*mut c_void, UvLoopAlive>(symbol);
    loops.into_iter().any(|event_loop| alive(event_loop as *const c_void) != 0)
}

#[cfg(not(target_os = "linux"))]
unsafe fn owner_uv_loops_referenced() -> bool { !known_uv_loops().is_empty() }

#[no_mangle]
pub extern "C" fn thaw_napi_async_work_pending() -> u8 {
    let owner = std::thread::current().id();
    let ready = ready_events().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter().any(|event| unsafe { event.owner() == owner });
    let pending = HOST.with(|host| host.borrow().has_active_async_work())
        || host_threadsafe_state(true) || ready
        || unsafe { owner_uv_loops_referenced() };
    if pending && napi_trace_enabled() {
        napi_trace_keepalive("pending_query", ready, unsafe { owner_uv_loops_referenced() });
    }
    u8::from(pending)
}

/// Runs queued completion callbacks on the calling thread and waits until all
/// work submitted by native addons has completed. Generated executables call
/// this once user `main` returns.
#[no_mangle]
pub extern "C" fn thaw_napi_run_async_work() -> usize {
    let mut completed = 0;
    loop {
        completed += thaw_napi_poll_async_work();
        let ready = ready_events()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter().any(|event| unsafe { event.owner() == std::thread::current().id() });
        let uv_alive = unsafe { poll_uv_loop() };
        if HOST.with(|host| {
            let host = host.borrow();
            !host.has_active_async_work() && !host.has_active_cleanup()
        }) && !host_threadsafe_state(true)
            && !ready
            && !uv_alive
        {
            break;
        }
        if napi_trace_enabled() {
            napi_trace_keepalive("run_async_work_idle", ready, uv_alive);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    if !host_threadsafe_state(false) {
        retire_owned_envs();
    }
    completed
}
