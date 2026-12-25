package cc.zhuwenq.deskmesh;

import android.os.Bundle;
import android.os.ParcelFileDescriptor;

// A non-daemon Shizuku UserService running with ADB shell (UID 2000) privileges.
interface ITvMaintenance {
    void destroy() = 16777114;
    String audioDevice() = 1;
    boolean stopApp(String packageName) = 2;
    String installApk(in ParcelFileDescriptor apk, long sizeBytes) = 3;
    Bundle execCommand(String command, String cwd, in String[] envKeys, in String[] envValues, int timeoutSecs) = 4;
}
