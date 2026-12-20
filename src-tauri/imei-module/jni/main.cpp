// Laiyu IMEI Zygisk module (API v4, Magisk 26+).
//
// Loads hook.dex (com.laiyu.imei.ImeiHook) into selected processes
// after specialization. The Java side wraps the telephony binder
// services so Settings / privileged apps see each phone's own custom
// IMEI (persist.radio.imei) instead of the emulator modem's hardcoded
// value. See ../README.md for the design and scope rationale.
//
// Scope: only processes that plausibly read the IMEI are injected
// (Settings, phone, SystemUI, dialer/telecom, telephony providers,
// shell, and any system-uid process), plus every process when
// persist.laiyu.imei.scope=all. Denylisted processes are never
// touched. Everything else dlcloses the module library.

#include <android/log.h>
#include <fcntl.h>
#include <jni.h>
#include <map>
#include <mutex>
#include <string>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/system_properties.h>
#include <time.h>
#include <unistd.h>
#include <vector>

#include "zygisk.hpp"

#define LOG_TAG "LaiyuImei"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)

namespace {

std::string g_process_name;
bool g_target = false;
zygisk::Api *g_api = nullptr;
// Kept alive for the life of the process: InMemoryDexClassLoader
// references the buffer.
std::vector<char> g_dex;

std::string get_prop(const char *key) {
    char buf[PROP_VALUE_MAX] = {0};
    int len = __system_property_get(key, buf);
    return len > 0 ? std::string(buf, len) : std::string();
}

bool starts_with(const std::string &s, const char *prefix) {
    size_t n = strlen(prefix);
    return s.size() >= n && s.compare(0, n, prefix) == 0;
}

bool is_target_process(const std::string &name, int uid) {
    if (get_prop("persist.laiyu.imei.scope") == "all") {
        return true;
    }
    if (uid >= 0 && uid < 10000) {
        return true; // system processes (Settings=1000, phone=1001, ...)
    }
    static const char *kPrefixes[] = {
        "com.android.settings",
        "com.android.phone",
        "com.android.systemui",
        "com.android.dialer",
        "com.google.android.dialer",
        "com.android.telecom",
        "com.android.server.telecom",
        "com.android.providers.telephony",
        "com.android.shell",
        "com.android.cellbroadcastreceiver",
        "com.android.mms",
        "com.google.android.apps.messaging",
    };
    for (const char *p : kPrefixes) {
        if (starts_with(name, p)) {
            return true;
        }
    }
    return false;
}

std::string jstring_to_string(JNIEnv *env, jstring s) {
    if (s == nullptr) return "";
    const char *chars = env->GetStringUTFChars(s, nullptr);
    if (chars == nullptr) return "";
    std::string out(chars);
    env->ReleaseStringUTFChars(s, chars);
    return out;
}

bool read_module_file(zygisk::Api *api, const char *name,
                      std::vector<char> *out) {
    int dir_fd = api->getModuleDir();
    if (dir_fd < 0) {
        LOGI("getModuleDir failed");
        return false;
    }
    int fd = openat(dir_fd, name, O_RDONLY | O_CLOEXEC);
    close(dir_fd);
    if (fd < 0) {
        LOGI("open %s failed", name);
        return false;
    }
    char buf[16384];
    ssize_t n;
    while ((n = read(fd, buf, sizeof(buf))) > 0) {
        out->insert(out->end(), buf, buf + n);
    }
    close(fd);
    return n == 0 && !out->empty();
}

// Ask the root companion to append a line to the module log file.
// Only for the processes that matter, to keep the log readable.
void companion_log(zygisk::Api *api, const std::string &line) {
    int fd = api->connectCompanion();
    if (fd < 0) return;
    ssize_t ignored = write(fd, line.data(), line.size());
    (void)ignored;
    close(fd);
}

// ---- beta.144: companion value channel ----
//
// beta.143 evidence (Delta_Station): module injected, binders
// republished, but every reply passed through with no valid custom
// value while persist.radio.imei was set. com.android.phone cannot
// read persist.radio.* from its own process (SELinux property
// context), so __system_property_get in-process returns empty. The
// root companion can read both the properties and
// /data/adb/modules/laiyu_imei/identity.txt (written by LaiyuPhone
// on 应用身份 and by post-fs-data.sh at boot), so values are fetched
// from the companion ("GETVALS\n" -> key=value lines), cached here,
// and refreshed at most once per 5 s on the binder path so an
// identity change applies without a process restart. A failed fetch
// keeps the previous cache; a direct property read remains the
// fallback when the cache has no value.

std::map<std::string, std::string> g_values;      // imei/imei2/meid/phone
std::map<std::string, std::string> g_value_src;   // file/prop/empty
std::mutex g_values_mutex;
time_t g_values_fetched_at = 0;

std::string mask_value(const std::string &v) {
    if (v.size() <= 4) return "****";
    return "****" + v.substr(v.size() - 4);
}

// Fetch values from the companion. Returns true when a reply was
// parsed (cache replaced, even if values are empty — the companion
// is authoritative); false keeps the old cache.
bool companion_fetch_values(zygisk::Api *api) {
    int fd = api->connectCompanion();
    if (fd < 0) return false;
    struct timeval tv;
    tv.tv_sec = 2;
    tv.tv_usec = 0;
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
    const char *req = "GETVALS\n";
    if (write(fd, req, strlen(req)) < 0) {
        close(fd);
        return false;
    }
    shutdown(fd, SHUT_WR); // companion reads to EOF, then replies
    std::string reply;
    char buf[1024];
    ssize_t n;
    while ((n = read(fd, buf, sizeof(buf))) > 0) {
        reply.append(buf, n);
        if (reply.size() > 8192) break;
    }
    close(fd);
    if (reply.empty()) return false;
    std::map<std::string, std::string> values;
    std::map<std::string, std::string> src;
    size_t pos = 0;
    while (pos < reply.size()) {
        size_t eol = reply.find('\n', pos);
        std::string line = reply.substr(
            pos, eol == std::string::npos ? std::string::npos : eol - pos);
        pos = eol == std::string::npos ? reply.size() : eol + 1;
        if (!line.empty() && line.back() == '\r') line.pop_back();
        size_t eq = line.find('=');
        if (eq == std::string::npos) continue;
        std::string k = line.substr(0, eq);
        std::string v = line.substr(eq + 1);
        if (k == "imei" || k == "imei2" || k == "meid" || k == "phone") {
            values[k] = v;
        } else if (k.size() > 4 && k.compare(k.size() - 4, 4, "_src") == 0) {
            src[k.substr(0, k.size() - 4)] = v;
        }
    }
    if (values.empty()) return false;
    std::lock_guard<std::mutex> lock(g_values_mutex);
    g_values = values;
    g_value_src = src;
    g_values_fetched_at = time(nullptr);
    return true;
}

// Throttled refresh: at most one companion round-trip per 5 s, and
// never block a binder thread behind another thread's refresh.
void refresh_values_throttled(zygisk::Api *api) {
    if (api == nullptr) return;
    {
        std::lock_guard<std::mutex> lock(g_values_mutex);
        if (time(nullptr) - g_values_fetched_at < 5) return;
        // Claim the slot before dropping the lock so concurrent
        // binder threads do not stampede the companion.
        g_values_fetched_at = time(nullptr);
    }
    companion_fetch_values(api);
}

std::string cached_value(const std::string &key) {
    std::lock_guard<std::mutex> lock(g_values_mutex);
    auto it = g_values.find(key);
    return it == g_values.end() ? std::string() : it->second;
}

std::string values_summary() {
    std::lock_guard<std::mutex> lock(g_values_mutex);
    std::string out;
    for (const char *k : {"imei", "imei2", "meid", "phone"}) {
        auto it = g_values.find(k);
        auto st = g_value_src.find(k);
        if (!out.empty()) out += " ";
        out += k;
        out += "=";
        out += (it == g_values.end() || it->second.empty())
                   ? "<empty>"
                   : mask_value(it->second);
        out += "(";
        out += st == g_value_src.end() ? "?" : st->second;
        out += ")";
    }
    return out;
}

jstring native_get_prop(JNIEnv *env, jclass, jstring key) {
    std::string k = jstring_to_string(env, key);
    const char *cache_key = nullptr;
    if (k == "persist.radio.imei") cache_key = "imei";
    else if (k == "persist.radio.imei2") cache_key = "imei2";
    else if (k == "persist.radio.meid") cache_key = "meid";
    else if (k == "gsm.sim.phone_number") cache_key = "phone";
    if (cache_key != nullptr) {
        refresh_values_throttled(g_api);
        std::string v = cached_value(cache_key);
        if (!v.empty()) return env->NewStringUTF(v.c_str());
    }
    std::string v = get_prop(k.c_str());
    return env->NewStringUTF(v.c_str());
}

bool is_important_process() {
    return g_process_name == "com.android.phone" ||
           g_process_name == "com.android.settings" ||
           g_process_name == "com.android.systemui";
}

void native_log(JNIEnv *env, jclass, jstring message) {
    std::string m = jstring_to_string(env, message);
    LOGI("%s", m.c_str());
    // beta.140: hook install/rewrite events must land in imei.log via
    // the companion, not only logcat — silent fail-open made the
    // beta.139 failure invisible in LaiyuPhone's status view. Java
    // log lines are already rate-limited (install, republish,
    // codeMap, first rewrite/pass-through).
    if (g_api != nullptr && is_important_process()) {
        companion_log(g_api, m + "\n");
    }
}

bool load_hook_dex(JNIEnv *env) {
    jclass loader_cls = env->FindClass("dalvik/system/InMemoryDexClassLoader");
    if (loader_cls == nullptr) {
        env->ExceptionClear();
        LOGI("InMemoryDexClassLoader not found");
        return false;
    }
    jmethodID loader_ctor = env->GetMethodID(
        loader_cls, "<init>",
        "(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V");
    jobject buffer = env->NewDirectByteBuffer(g_dex.data(), g_dex.size());
    jobject loader = env->NewObject(loader_cls, loader_ctor, buffer, nullptr);
    if (loader == nullptr) {
        env->ExceptionClear();
        LOGI("dex classloader creation failed");
        return false;
    }
    jclass class_loader_cls = env->FindClass("java/lang/ClassLoader");
    jmethodID load_class = env->GetMethodID(
        class_loader_cls, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;");
    jstring class_name = env->NewStringUTF("com.laiyu.imei.ImeiHook");
    auto hook_cls = (jclass)env->CallObjectMethod(loader, load_class, class_name);
    if (hook_cls == nullptr) {
        env->ExceptionClear();
        LOGI("ImeiHook class load failed");
        return false;
    }
    JNINativeMethod methods[] = {
        {"nativeGetProp", "(Ljava/lang/String;)Ljava/lang/String;",
         (void *)native_get_prop},
        {"nativeLog", "(Ljava/lang/String;)V", (void *)native_log},
    };
    if (env->RegisterNatives(hook_cls, methods, 2) != 0) {
        env->ExceptionClear();
        LOGI("RegisterNatives failed");
        return false;
    }
    jmethodID init = env->GetStaticMethodID(
        hook_cls, "init", "(Ljava/lang/String;)V");
    if (init == nullptr) {
        env->ExceptionClear();
        LOGI("ImeiHook.init not found");
        return false;
    }
    jstring proc = env->NewStringUTF(g_process_name.c_str());
    env->CallStaticVoidMethod(hook_cls, init, proc);
    if (env->ExceptionCheck()) {
        env->ExceptionClear();
        LOGI("ImeiHook.init threw");
        return false;
    }
    return true;
}

class LaiyuImeiModule : public zygisk::ModuleBase {
public:
    void onLoad(zygisk::Api *api, JNIEnv *env) override {
        api_ = api;
        g_api = api;
        env_ = env;
    }

    void preAppSpecialize(zygisk::AppSpecializeArgs *args) override {
        g_process_name = jstring_to_string(env_, args->nice_name);
        int uid = args->uid;
        if (api_->getFlags() & zygisk::PROCESS_ON_DENYLIST) {
            LOGI("skip denylisted %s", g_process_name.c_str());
            if (is_important_process()) {
                companion_log(api_, "skip denylisted " + g_process_name + "\n");
            }
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        if (args->is_child_zygote != nullptr && *args->is_child_zygote) {
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        g_target = is_target_process(g_process_name, uid);
        if (!g_target) {
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        if (!read_module_file(api_, "hook.dex", &g_dex)) {
            LOGI("hook.dex unreadable in %s", g_process_name.c_str());
            g_target = false;
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        // beta.144: fetch identity values from the root companion
        // before specialization (zygote context, companion always
        // reachable); the binder path refreshes throttled after that.
        bool fetched = companion_fetch_values(api_);
        if (is_important_process()) {
            companion_log(api_, "inject " + g_process_name +
                                    " uid=" + std::to_string(uid) + "\n");
            companion_log(api_, "vals fetch " +
                                    std::string(fetched ? "ok " : "FAILED ") +
                                    values_summary() + " in " +
                                    g_process_name + "\n");
        }
    }

    void postAppSpecialize(const zygisk::AppSpecializeArgs *) override {
        if (!g_target) return;
        bool ok = load_hook_dex(env_);
        if (!ok) {
            LOGI("hook load failed in %s", g_process_name.c_str());
        }
        if (is_important_process()) {
            companion_log(api_, std::string("dex load ") +
                                    (ok ? "ok" : "FAILED") + " in " +
                                    g_process_name + "\n");
        }
    }

private:
    zygisk::Api *api_ = nullptr;
    JNIEnv *env_ = nullptr;
};

// Parse identity.txt (key=value lines: imei/imei2/meid/phone).
std::map<std::string, std::string> read_identity_file() {
    std::map<std::string, std::string> out;
    int fd = open("/data/adb/modules/laiyu_imei/identity.txt",
                  O_RDONLY | O_CLOEXEC);
    if (fd < 0) return out;
    std::string content;
    char buf[1024];
    ssize_t n;
    while ((n = read(fd, buf, sizeof(buf))) > 0) {
        content.append(buf, n);
        if (content.size() > 8192) break;
    }
    close(fd);
    size_t pos = 0;
    while (pos < content.size()) {
        size_t eol = content.find('\n', pos);
        std::string line = content.substr(
            pos, eol == std::string::npos ? std::string::npos : eol - pos);
        pos = eol == std::string::npos ? content.size() : eol + 1;
        if (!line.empty() && line.back() == '\r') line.pop_back();
        size_t eq = line.find('=');
        if (eq == std::string::npos) continue;
        std::string k = line.substr(0, eq);
        if (k == "imei" || k == "imei2" || k == "meid" || k == "phone") {
            out[k] = line.substr(eq + 1);
        }
    }
    return out;
}

// Root companion, two protocols on the same socket:
//  - "GETVALS\n" (beta.144): reply key=value lines (+ <key>_src=
//    file/prop/empty) for imei/imei2/meid/phone. identity.txt is
//    authoritative per key; the persist.radio.* / gsm.* properties
//    (readable here as root, unlike in com.android.phone) fill gaps.
//  - anything else: append the line to the module log file so
//    LaiyuPhone's status view (and the user, via adb) can confirm
//    the module actually loaded into Settings/phone after a reboot.
void companion_handler(int client) {
    char buf[4096];
    ssize_t n = 0;
    while (n < (ssize_t)sizeof(buf) - 1) {
        ssize_t r = read(client, buf + n, sizeof(buf) - 1 - n);
        if (r <= 0) break;
        n += r;
    }
    if (n <= 0) return;
    buf[n] = '\0';
    if (strncmp(buf, "GETVALS", 7) == 0) {
        std::map<std::string, std::string> file = read_identity_file();
        static const struct {
            const char *key;
            const char *prop;
        } kKeys[] = {
            {"imei", "persist.radio.imei"},
            {"imei2", "persist.radio.imei2"},
            {"meid", "persist.radio.meid"},
            {"phone", "gsm.sim.phone_number"},
        };
        std::string reply;
        for (const auto &k : kKeys) {
            std::string v;
            const char *src = "empty";
            auto it = file.find(k.key);
            if (it != file.end() && !it->second.empty()) {
                v = it->second;
                src = "file";
            } else {
                v = get_prop(k.prop);
                if (!v.empty()) src = "prop";
            }
            reply += k.key;
            reply += "=";
            reply += v;
            reply += "\n";
            reply += k.key;
            reply += "_src=";
            reply += src;
            reply += "\n";
        }
        ssize_t ignored = write(client, reply.data(), reply.size());
        (void)ignored;
        return;
    }
    const char *path = "/data/adb/modules/laiyu_imei/imei.log";
    struct stat st;
    if (stat(path, &st) == 0 && st.st_size > 256 * 1024) {
        truncate(path, 0); // keep the log bounded
    }
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return;
    char stamp[64];
    time_t now = time(nullptr);
    struct tm tmv;
    localtime_r(&now, &tmv);
    int len = strftime(stamp, sizeof(stamp), "%Y-%m-%d %H:%M:%S ", &tmv);
    if (len > 0) {
        ssize_t ignored = write(fd, stamp, len);
        (void)ignored;
    }
    ssize_t ignored = write(fd, buf, n);
    (void)ignored;
    close(fd);
}

} // namespace

REGISTER_ZYGISK_MODULE(LaiyuImeiModule)
REGISTER_ZYGISK_COMPANION(companion_handler)
