// RhaiHook: a call into the game's code, with a fault caught.
//
// Rust has no __try: a fault in a game function (a native called with wrong
// arguments) would kill the game. Here it is caught and its code returned;
// no Rust frame sits between the __try and the game's code, so no Rust code
// is skipped.
#include <windows.h>

typedef void (*rh_handler)(void *context);

// 0: the function returned; otherwise the exception code (0xC0000005...).
unsigned long rh_call_guarded(rh_handler handler, void *context) {
    __try {
        handler(context);
        return 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return GetExceptionCode();
    }
}
