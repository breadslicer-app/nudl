// "Leer QR" (`apps/gui/src/scan.rs`): the back camera through Camera2, its
// YUV_420_888 frames handed to Rust as they come (`nativeFrame`, registered
// by `apps/gui/src/android.rs`), which decodes the QR and shows the preview.
// Everything camera runs on one thread of its own ("nudl-camera"), never on
// the UI thread. NudlActivity asks for the permission, opens it when the
// scanner shows and closes it when the scanner closes or the app pauses.

package com.synrgstudio.nudl;

import android.app.Activity;
import android.content.Context;
import android.graphics.ImageFormat;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.OutputConfiguration;
import android.hardware.camera2.params.SessionConfiguration;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;
import android.util.Size;
import android.view.Surface;
import java.util.Collections;

final class QrScanner {
    private static final String TAG = "nudl";
    // What Rust shows (`scan::State`).
    static final int OPENING = 0;
    static final int LIVE = 1;
    static final int DENIED = 2;
    static final int NO_CAMERA = 3;
    static final int FAILED = 4;
    // The frames asked for, in the sensor's (landscape) terms: enough for a
    // QR across the frame, light to copy and decode.
    private static final int MAX_W = 1280;
    private static final int MAX_H = 960;

    /** One frame: the Y plane, then U and V with their strides; `rotation` turns it upright. */
    static native void nativeFrame(java.nio.ByteBuffer y, int yRow, java.nio.ByteBuffer u, java.nio.ByteBuffer v,
            int uvRow, int uvPixel, int w, int h, int rotation);

    static native void nativeState(int state, String why);

    private final Activity activity;
    private final Handler handler;
    // Only touched on the camera thread.
    private CameraDevice camera;
    private CameraCaptureSession session;
    private ImageReader reader;
    private boolean opening;
    private int rotation;
    private boolean frameFailed;

    QrScanner(Activity activity) {
        this.activity = activity;
        HandlerThread thread = new HandlerThread("nudl-camera");
        thread.start();
        handler = new Handler(thread.getLooper());
    }

    static void state(int state, String why) {
        try {
            nativeState(state, why);
        } catch (UnsatisfiedLinkError e) {
            Log.e(TAG, "scan: no native side", e);
        }
    }

    /** Opens the back camera (the permission is granted); nothing when it is open already. */
    void open() {
        handler.post(this::doOpen);
    }

    /** Releases the camera. */
    void close() {
        handler.post(this::doClose);
    }

    private void doOpen() {
        if (camera != null || opening) {
            return;
        }
        CameraManager cm = (CameraManager) activity.getSystemService(Context.CAMERA_SERVICE);
        String id = null;
        CameraCharacteristics chars = null;
        try {
            for (String c : cm == null ? new String[0] : cm.getCameraIdList()) {
                CameraCharacteristics ch = cm.getCameraCharacteristics(c);
                Integer facing = ch.get(CameraCharacteristics.LENS_FACING);
                if (id == null || facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) {
                    id = c;
                    chars = ch;
                    if (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) {
                        break;
                    }
                }
            }
        } catch (Exception e) {
            state(FAILED, e.toString());
            return;
        }
        if (id == null) {
            state(NO_CAMERA, "");
            return;
        }
        StreamConfigurationMap map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        Size size = map == null ? null : pick(map.getOutputSizes(ImageFormat.YUV_420_888));
        if (size == null) {
            state(NO_CAMERA, "");
            return;
        }
        Integer sensor = chars.get(CameraCharacteristics.SENSOR_ORIENTATION);
        Integer facing = chars.get(CameraCharacteristics.LENS_FACING);
        int display = displayDegrees();
        int s = sensor == null ? 90 : sensor;
        rotation = facing != null && facing == CameraCharacteristics.LENS_FACING_FRONT
                ? (s + display) % 360
                : (s - display + 360) % 360;
        reader = ImageReader.newInstance(size.getWidth(), size.getHeight(), ImageFormat.YUV_420_888, 2);
        reader.setOnImageAvailableListener(this::frame, handler);
        opening = true;
        frameFailed = false;
        state(OPENING, "");
        try {
            cm.openCamera(id, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice device) {
                    if (!opening) {
                        // Closed meanwhile.
                        device.close();
                        return;
                    }
                    opening = false;
                    camera = device;
                    startSession(device);
                }

                @Override
                public void onDisconnected(CameraDevice device) {
                    // Another app took it, or it went away.
                    boolean ours = device == camera || opening;
                    device.close();
                    if (ours) {
                        doClose();
                        state(FAILED, "another app took the camera");
                    }
                }

                @Override
                public void onError(CameraDevice device, int error) {
                    boolean ours = device == camera || opening;
                    device.close();
                    if (ours) {
                        doClose();
                        state(FAILED, "error " + error);
                    }
                }
            }, handler);
        } catch (SecurityException e) {
            doClose();
            state(DENIED, "");
        } catch (Exception e) {
            doClose();
            state(FAILED, e.toString());
        }
    }

    private void startSession(final CameraDevice device) {
        final ImageReader r = reader;
        if (r == null) {
            return;
        }
        try {
            OutputConfiguration out = new OutputConfiguration(r.getSurface());
            SessionConfiguration config = new SessionConfiguration(SessionConfiguration.SESSION_REGULAR,
                    Collections.singletonList(out), handler::post, new CameraCaptureSession.StateCallback() {
                        @Override
                        public void onConfigured(CameraCaptureSession s) {
                            if (device != camera) {
                                s.close();
                                return;
                            }
                            session = s;
                            try {
                                CaptureRequest.Builder b = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                                b.addTarget(r.getSurface());
                                b.set(CaptureRequest.CONTROL_AF_MODE, focusMode(device));
                                b.set(CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO);
                                s.setRepeatingRequest(b.build(), null, handler);
                                state(LIVE, "");
                            } catch (CameraAccessException | IllegalStateException e) {
                                doClose();
                                state(FAILED, e.toString());
                            }
                        }

                        @Override
                        public void onConfigureFailed(CameraCaptureSession s) {
                            doClose();
                            state(FAILED, "could not set it up");
                        }
                    });
            device.createCaptureSession(config);
        } catch (CameraAccessException | IllegalStateException | IllegalArgumentException e) {
            doClose();
            state(FAILED, e.toString());
        }
    }

    /** Continuous focus if the camera has it (a QR held close needs it). */
    private int focusMode(CameraDevice device) {
        try {
            CameraManager cm = (CameraManager) activity.getSystemService(Context.CAMERA_SERVICE);
            int[] modes = cm.getCameraCharacteristics(device.getId()).get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
            if (modes != null) {
                for (int m : modes) {
                    if (m == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE) {
                        return m;
                    }
                }
                for (int m : modes) {
                    if (m == CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO) {
                        return m;
                    }
                }
            }
        } catch (Exception e) {
            Log.w(TAG, "scan: no focus modes", e);
        }
        return CaptureRequest.CONTROL_AF_MODE_OFF;
    }

    private void frame(ImageReader r) {
        Image img;
        try {
            img = r.acquireLatestImage();
        } catch (IllegalStateException e) {
            return;
        }
        if (img == null) {
            return;
        }
        try {
            Image.Plane[] p = img.getPlanes();
            nativeFrame(p[0].getBuffer(), p[0].getRowStride(), p[1].getBuffer(), p[2].getBuffer(),
                    p[1].getRowStride(), p[1].getPixelStride(), img.getWidth(), img.getHeight(), rotation);
        } catch (Throwable e) {
            if (!frameFailed) {
                frameFailed = true;
                Log.e(TAG, "scan: cannot hand a frame over", e);
            }
        } finally {
            img.close();
        }
    }

    private void doClose() {
        opening = false;
        if (session != null) {
            try {
                session.close();
            } catch (Exception ignored) {
                // Closing anyway.
            }
            session = null;
        }
        if (camera != null) {
            camera.close();
            camera = null;
        }
        if (reader != null) {
            reader.close();
            reader = null;
        }
    }

    /** The largest size within MAX_W × MAX_H (else the smallest there is). */
    private static Size pick(Size[] sizes) {
        if (sizes == null || sizes.length == 0) {
            return null;
        }
        Size best = null;
        Size smallest = sizes[0];
        for (Size s : sizes) {
            long area = (long) s.getWidth() * s.getHeight();
            if (area < (long) smallest.getWidth() * smallest.getHeight()) {
                smallest = s;
            }
            if (s.getWidth() <= MAX_W && s.getHeight() <= MAX_H
                    && (best == null || area > (long) best.getWidth() * best.getHeight())) {
                best = s;
            }
        }
        return best != null ? best : smallest;
    }

    @SuppressWarnings("deprecation")
    private int displayDegrees() {
        int r;
        try {
            r = activity.getWindowManager().getDefaultDisplay().getRotation();
        } catch (Exception e) {
            r = Surface.ROTATION_0;
        }
        switch (r) {
            case Surface.ROTATION_90: return 90;
            case Surface.ROTATION_180: return 180;
            case Surface.ROTATION_270: return 270;
            default: return 0;
        }
    }
}
