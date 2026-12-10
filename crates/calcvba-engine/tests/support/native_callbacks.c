#include <stdint.h>
#include <stdlib.h>

#ifdef _WIN32
#define EXPORT __declspec(dllexport)
#define CALLBACK __stdcall
#else
#include <pthread.h>
#define EXPORT __attribute__((visibility("default")))
#define CALLBACK
#endif

typedef int32_t (CALLBACK *Compare)(const void *, const void *);
typedef int32_t (CALLBACK *Visit)(int32_t, intptr_t);

EXPORT void ProbeSort(int32_t *items, int32_t length, Compare compare) {
    qsort(items, (size_t)length, sizeof *items, compare);
}

EXPORT int32_t ProbeReadLong(const int32_t *value) {
    return *value;
}

EXPORT int32_t ProbeEnumerate(Visit visit, intptr_t context) {
    int32_t seen = 0;
    for (int32_t item = -2; item <= 2; ++item) {
        ++seen;
        if (!visit(item, context)) {
            break;
        }
    }
    return seen;
}

EXPORT int32_t ProbeFault(Visit visit) {
    return visit(17, 0);
}

#ifndef _WIN32
typedef int64_t (CALLBACK *WideVisit)(int64_t);
static _Thread_local uintptr_t outer_callback;

EXPORT int32_t ProbeNestOuter(Visit visit) {
    uintptr_t previous = outer_callback;
    outer_callback = (uintptr_t)visit;
    int32_t result = visit(9, 0);
    outer_callback = previous;
    return result;
}

EXPORT int64_t ProbeNestInner(WideVisit visit) {
    // Compare the addresses before calling through a different ABI.
    if ((uintptr_t)visit == outer_callback) {
        return -1;
    }
    return visit(INT64_C(4294967303));
}

typedef struct {
    Visit visit;
    int32_t result;
} ThreadCall;

static void *visit_on_another_thread(void *argument) {
    ThreadCall *call = argument;
    call->result = call->visit(31, 0);
    return NULL;
}

EXPORT int32_t ProbeOtherThread(Visit visit) {
    pthread_t thread;
    ThreadCall call = { visit, -1 };
    if (pthread_create(&thread, NULL, visit_on_another_thread, &call)) {
        return -2;
    }
    if (pthread_join(thread, NULL)) {
        abort();
    }
    return call.result;
}
#endif
