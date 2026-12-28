#include <errno.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#include <oleauto.h>
#define EXPORT __declspec(dllexport)
typedef VARIANT ProbeVariant;
typedef SAFEARRAY ProbeArray;
#else
#define EXPORT __attribute__((visibility("default")))
typedef struct {
    uint16_t vt;
    uint16_t reserved[3];
    union {
        int32_t lVal;
        uintptr_t slots[2];
    };
} ProbeVariant;
typedef struct {
    uint16_t cDims;
    uint16_t fFeatures;
    uint32_t cbElements;
    uint32_t cLocks;
    void *pvData;
    struct {
        uint32_t cElements;
        int32_t lLbound;
    } rgsabound[1];
} ProbeArray;
#endif

#ifndef PROBE_MARKER
#define PROBE_MARKER 0
#endif

static void record_error(int32_t value) {
#ifdef _WIN32
    SetLastError((DWORD)value);
#else
    errno = value;
#endif
}

EXPORT int32_t ProbeLong(int32_t value) {
    record_error(1234);
    return value + PROBE_MARKER + 1;
}

EXPORT int32_t ProbeByVal(uint8_t b, int16_t i, int32_t l, int64_t ll,
                          intptr_t p, int16_t flag, float single_value,
                          double double_value, int64_t cy, double date_value,
                          ProbeVariant v) {
    return b == 250 && i == -31000 && l == -2000000000 && ll == INT64_C(9007199254740993) &&
           p == INT64_C(4294967303) && flag == -1 && single_value == 1.25f &&
           double_value == 2.5 && cy == -123456 && date_value == 36526.5 &&
           v.vt == 3 && v.lVal == 12;
}

EXPORT void ProbeByRef(uint8_t *b, int16_t *i, int32_t *l, int64_t *ll,
                       intptr_t *p, int16_t *flag, float *single_value,
                       double *double_value, int64_t *cy, double *date_value,
                       ProbeVariant *v) {
    *b = 250;
    *i = -31000;
    *l = -2000000000;
    *ll = INT64_C(9007199254740993);
    *p = INT64_C(4294967303);
    *flag = -1;
    *single_value = 1.25f;
    *double_value = 2.5;
    *cy = -123456;
    *date_value = 36526.5;
    v->lVal = 12;
}

EXPORT int32_t ProbeText(char *by_value, char **by_reference) {
    if (!by_value || !by_reference || !*by_reference ||
        strcmp(by_value, "abc") || strcmp(*by_reference, "def")) {
        return 0;
    }
    by_value[0] = 'A';
    (*by_reference)[2] = 'F';
    return 1;
}

EXPORT int32_t ProbeAny(int32_t *left, int32_t *right) {
    if (left != right || *left != 8) {
        return 0;
    }
    *right = 21;
    return 1;
}

EXPORT int32_t ProbeArrayWrite(ProbeArray **array_slot) {
    ProbeArray *array = *array_slot;
    if (!array || array->cDims != 1 || array->cbElements != sizeof(int32_t) ||
        array->rgsabound[0].cElements != 3 || array->rgsabound[0].lLbound != 4) {
        return 0;
    }
    ((int32_t *)array->pvData)[1] = 77;
    return 1;
}

typedef struct {
    double n;
    int32_t count;
} ProbeRecord;

EXPORT ProbeRecord ProbeRecordResult(double n, int32_t count) {
    ProbeRecord result = { n, count };
    return result;
}

EXPORT ProbeVariant ProbeVariantResult(int32_t value) {
    ProbeVariant result = { 0 };
    result.vt = 3;
    result.lVal = value;
    return result;
}

typedef struct {
    double x, y;
} ProbePair;

EXPORT ProbePair ProbePairResult(double x, double y) {
    ProbePair result = { x, y };
    return result;
}

typedef struct {
    float a, b, c, d;
} ProbeQuad;

EXPORT ProbeQuad ProbeQuadResult(float first) {
    ProbeQuad result = { first, first + 1, first + 2, first + 3 };
    return result;
}

typedef struct {
    double a, b, c, d, e;
} ProbeWide;

EXPORT ProbeWide ProbeWideResult(double first) {
    ProbeWide result = { first, first + 1, first + 2, first + 3, first + 4 };
    return result;
}

EXPORT int32_t ProbeStack(int32_t a, int32_t b, int32_t c, int32_t d, int32_t e,
                          int32_t f, int32_t g, int32_t h, uint8_t i, int16_t j,
                          uint8_t k, int32_t l, int16_t m, int64_t n) {
    return a == 1 && b == 2 && c == 3 && d == 4 && e == 5 && f == 6 && g == 7 &&
           h == 8 && i == 250 && j == -31000 && k == 7 && l == -2000000000 &&
           m == -1 && n == INT64_C(9007199254740993);
}
