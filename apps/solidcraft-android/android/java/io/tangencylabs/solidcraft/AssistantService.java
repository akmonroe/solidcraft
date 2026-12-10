package io.tangencylabs.solidcraft;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.util.Log;

/**
 * Foreground service that keeps the process (and the assistant agent loop) alive while the
 * Activity is backgrounded or its window is gone. The Rust side drives the work; this service
 * holds the FGS token, a partial wake lock, and the ongoing / finished notifications.
 */
public final class AssistantService extends Service {
    private static final String TAG = "SolidCraftAssistant";

    public static final String ACTION_START = "io.tangencylabs.solidcraft.assistant.START";
    public static final String ACTION_PROGRESS = "io.tangencylabs.solidcraft.assistant.PROGRESS";
    public static final String ACTION_FINISH = "io.tangencylabs.solidcraft.assistant.FINISH";
    public static final String ACTION_STOP = "io.tangencylabs.solidcraft.assistant.STOP";
    public static final String EXTRA_STEP = "step";
    public static final String EXTRA_SUMMARY = "summary";
    public static final String EXTRA_OK = "ok";

    private static final String CHANNEL_PROGRESS = "assistant_progress";
    private static final String CHANNEL_RESULT = "assistant_result";
    private static final int NOTIFY_PROGRESS = 5806;
    private static final int NOTIFY_RESULT = 5807;
    private static final long WAKE_LOCK_MS = 30L * 60L * 1000L;
    /** How often to poke the native event loop while Suspended (no compositor frames). */
    private static final long LOGIC_PULSE_MS = 250L;

    private static volatile boolean active;

    private PowerManager.WakeLock wakeLock;
    private String lastStep = "";
    private final Handler pulse = new Handler(Looper.getMainLooper());
    private final Runnable pulseLogic = new Runnable() {
        @Override
        public void run() {
            if (!active) {
                return;
            }
            SolidCraftActivity.pulseAssistantLogic();
            pulse.postDelayed(this, LOGIC_PULSE_MS);
        }
    };

    public static boolean isActive() {
        return active;
    }

    @Override
    public void onCreate() {
        super.onCreate();
        ensureChannels();
        acquireWakeLock();
        active = true;
        pulse.removeCallbacks(pulseLogic);
        pulse.postDelayed(pulseLogic, LOGIC_PULSE_MS);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null) {
            stopSelf();
            return START_NOT_STICKY;
        }
        String action = intent.getAction();
        if (ACTION_STOP.equals(action)) {
            Log.i(TAG, "stop requested from notification");
            SolidCraftActivity.requestAssistantStop();
            return START_STICKY;
        }
        if (ACTION_FINISH.equals(action)) {
            boolean ok = intent.getBooleanExtra(EXTRA_OK, true);
            String summary = intent.getStringExtra(EXTRA_SUMMARY);
            if (summary == null) {
                summary = "";
            }
            showFinishedNotification(ok, summary);
            stopForegroundCompat(true);
            releaseWakeLock();
            active = false;
            stopSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_PROGRESS.equals(action)) {
            String step = intent.getStringExtra(EXTRA_STEP);
            if (step != null) {
                lastStep = step;
            }
            // Re-assert foreground (typed) so a demoted / restarted service stays an FGS.
            promoteForeground(lastStep);
            return START_STICKY;
        }
        String step = intent.getStringExtra(EXTRA_STEP);
        if (step != null) {
            lastStep = step;
        }
        promoteForeground(lastStep);
        active = true;
        pulse.removeCallbacks(pulseLogic);
        pulse.postDelayed(pulseLogic, LOGIC_PULSE_MS);
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        active = false;
        pulse.removeCallbacks(pulseLogic);
        releaseWakeLock();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void ensureChannels() {
        if (Build.VERSION.SDK_INT < 26) {
            return;
        }
        NotificationManager nm = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
        if (nm == null) {
            return;
        }
        NotificationChannel progress = new NotificationChannel(
                CHANNEL_PROGRESS,
                "Assistant working",
                NotificationManager.IMPORTANCE_LOW);
        progress.setDescription("Shown while the SolidCraft assistant is working in the background.");
        progress.setShowBadge(false);
        nm.createNotificationChannel(progress);

        NotificationChannel result = new NotificationChannel(
                CHANNEL_RESULT,
                "Assistant finished",
                NotificationManager.IMPORTANCE_DEFAULT);
        result.setDescription("Shown when a background assistant run finishes or fails.");
        nm.createNotificationChannel(result);
    }

    private void promoteForeground(String step) {
        Notification n = buildProgressNotification(step);
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(
                    NOTIFY_PROGRESS,
                    n,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(NOTIFY_PROGRESS, n);
        }
        active = true;
    }

    private Notification buildProgressNotification(String step) {
        Intent open = new Intent(this, SolidCraftActivity.class);
        open.setAction(Intent.ACTION_MAIN);
        open.addCategory(Intent.CATEGORY_LAUNCHER);
        open.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent openPi = PendingIntent.getActivity(
                this,
                0,
                open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        Intent stop = new Intent(this, AssistantService.class);
        stop.setAction(ACTION_STOP);
        PendingIntent stopPi = PendingIntent.getService(
                this,
                1,
                stop,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        String title = "SolidCraft assistant working…";
        String body = (step == null || step.isEmpty()) ? "Running tools…" : step;

        Notification.Builder b = newNotificationBuilder(CHANNEL_PROGRESS)
                .setContentTitle(title)
                .setContentText(body)
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(openPi)
                .addAction(0, "Stop", stopPi)
                .setCategory(Notification.CATEGORY_SERVICE);
        if (Build.VERSION.SDK_INT >= 31) {
            b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        }
        return b.build();
    }

    private void showFinishedNotification(boolean ok, String summary) {
        Intent open = new Intent(this, SolidCraftActivity.class);
        open.setAction(Intent.ACTION_MAIN);
        open.addCategory(Intent.CATEGORY_LAUNCHER);
        open.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent openPi = PendingIntent.getActivity(
                this,
                2,
                open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        String title = ok ? "Assistant finished" : "Assistant error";
        String body = firstLine(summary);
        if (body.isEmpty()) {
            body = ok ? "Tap to open the chat." : "The run failed. Tap to open the chat.";
        }

        Notification n = newNotificationBuilder(CHANNEL_RESULT)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(new Notification.BigTextStyle().bigText(body))
                .setSmallIcon(ok
                        ? android.R.drawable.stat_sys_download_done
                        : android.R.drawable.stat_notify_error)
                .setAutoCancel(true)
                .setContentIntent(openPi)
                .setCategory(Notification.CATEGORY_STATUS)
                .build();

        NotificationManager nm = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
        if (nm != null) {
            nm.cancel(NOTIFY_PROGRESS);
            nm.notify(NOTIFY_RESULT, n);
        }
    }

    private Notification.Builder newNotificationBuilder(String channel) {
        if (Build.VERSION.SDK_INT >= 26) {
            return new Notification.Builder(this, channel);
        }
        return new Notification.Builder(this);
    }

    private void stopForegroundCompat(boolean removeNotification) {
        if (Build.VERSION.SDK_INT >= 24) {
            stopForeground(removeNotification
                    ? Service.STOP_FOREGROUND_REMOVE
                    : Service.STOP_FOREGROUND_DETACH);
        } else {
            stopForeground(removeNotification);
        }
    }

    private void acquireWakeLock() {
        if (wakeLock != null && wakeLock.isHeld()) {
            return;
        }
        PowerManager pm = (PowerManager) getSystemService(Context.POWER_SERVICE);
        if (pm == null) {
            return;
        }
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "SolidCraft:Assistant");
        wakeLock.setReferenceCounted(false);
        wakeLock.acquire(WAKE_LOCK_MS);
        Log.i(TAG, "partial wake lock acquired (" + WAKE_LOCK_MS + " ms)");
    }

    private void releaseWakeLock() {
        if (wakeLock != null && wakeLock.isHeld()) {
            wakeLock.release();
            Log.i(TAG, "partial wake lock released");
        }
        wakeLock = null;
    }

    private static String firstLine(String text) {
        if (text == null) {
            return "";
        }
        String t = text.trim();
        int nl = t.indexOf('\n');
        if (nl >= 0) {
            t = t.substring(0, nl).trim();
        }
        if (t.length() > 180) {
            t = t.substring(0, 177) + "…";
        }
        return t;
    }

    public static void startWorking(Context ctx, String step) {
        Intent i = new Intent(ctx, AssistantService.class);
        i.setAction(ACTION_START);
        if (step != null) {
            i.putExtra(EXTRA_STEP, step);
        }
        if (Build.VERSION.SDK_INT >= 26) {
            ctx.startForegroundService(i);
        } else {
            ctx.startService(i);
        }
    }

    public static void updateProgress(Context ctx, String step) {
        Intent i = new Intent(ctx, AssistantService.class);
        i.setAction(ACTION_PROGRESS);
        if (step != null) {
            i.putExtra(EXTRA_STEP, step);
        }
        ctx.startService(i);
    }

    public static void finish(Context ctx, boolean ok, String summary) {
        Intent i = new Intent(ctx, AssistantService.class);
        i.setAction(ACTION_FINISH);
        i.putExtra(EXTRA_OK, ok);
        if (summary != null) {
            i.putExtra(EXTRA_SUMMARY, summary);
        }
        ctx.startService(i);
    }
}
