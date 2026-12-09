// RhaiHook : un appel du code du jeu, une faute rattrapée.
//
// Rust n'a pas de __try : une faute dans une fonction du jeu (une native
// appelée avec de mauvais arguments) tuerait le jeu. Ici elle est rattrapée
// et son code rendu ; aucune trame Rust n'est entre le __try et le code du
// jeu, donc rien de Rust n'est sauté.
#include <windows.h>

typedef void (*rh_handler)(void *context);

// 0 : la fonction est revenue ; sinon le code de l'exception (0xC0000005...).
unsigned long rh_call_guarded(rh_handler handler, void *context) {
    __try {
        handler(context);
        return 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return GetExceptionCode();
    }
}
