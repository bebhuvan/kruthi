package io.github.bebhuvan.kruthi;

import android.content.Context;
import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.view.MotionEvent;
import android.view.View;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityNodeInfo.AccessibilityAction;
import android.view.accessibility.AccessibilityNodeProvider;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;

/**
 * Tells TalkBack, Switch Access and others what is on the screen. The app draws everything itself on one surface, so the
 * system sees no buttons or text. The app describes them, and they are passed on as if each was a
 * view. Used on the main thread only.
 */
final class Described extends View.AccessibilityDelegate {
    private static final int NONE = Integer.MIN_VALUE;

    /** Something on the screen, as `Description` in Rust has it. */
    private static final class Node {
        String id;
        String kind;
        String name;
        String value;
        Rect area;
        boolean canSwitch;
        boolean isOn;
        boolean isNews;

        /** The system knows views by numbers, and this one stays with its node. */
        int number() {
            return id.hashCode() & 0x7fffffff;
        }

        boolean canPress() {
            return kind.equals("Button") || kind.equals("Field");
        }
    }

    private final View screen;
    private final Engine engine;
    private final AccessibilityManager manager;
    private final AccessibilityManager.AccessibilityStateChangeListener listener =
            isOn -> update();
    private final Provider provider = new Provider();

    private List<Node> nodes = new ArrayList<>();
    private String page;
    private int focused = NONE;
    private int hovered = NONE;

    Described(View screen, Engine engine) {
        this.screen = screen;
        this.engine = engine;
        manager = (AccessibilityManager)
                screen.getContext().getSystemService(Context.ACCESSIBILITY_SERVICE);
        screen.setAccessibilityDelegate(this);
        screen.setOnHoverListener((view, event) -> hover(event));
        manager.addAccessibilityStateChangeListener(listener);
        update();
    }

    void close() {
        manager.removeAccessibilityStateChangeListener(listener);
    }

    /** Nothing is described while nobody listens. Not only TalkBack does: so does Switch Access. */
    private void update() {
        engine.setDescribed(manager.isEnabled());
    }

    /** What is on the screen now, as JSON. */
    void show(String description) {
        List<Node> before = nodes;
        nodes = new ArrayList<>();
        String nextPage = null;
        try {
            JSONArray all = new JSONArray(description);
            for (int i = 0; i < all.length(); i++) {
                JSONObject from = all.getJSONObject(i);
                Node node = new Node();
                node.id = from.getString("id");
                node.kind = from.getString("kind");
                node.name = from.getString("name");
                node.value = from.getString("value");
                JSONArray area = from.getJSONArray("area");
                node.area = new Rect(area.getInt(0), area.getInt(1), area.getInt(2), area.getInt(3));
                node.canSwitch = !from.isNull("isOn");
                node.isOn = from.optBoolean("isOn");
                node.isNews = from.getBoolean("isNews");
                nodes.add(node);
                if (node.kind.equals("Page")) {
                    nextPage = node.id;
                }
            }
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
        AccessibilityEvent changed = event(AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED, NONE);
        changed.setContentChangeTypes(AccessibilityEvent.CONTENT_CHANGE_TYPE_SUBTREE);
        send(changed);
        for (Node node : nodes) {
            if (node.isNews && find(before, node.number()) == null) {
                screen.announceForAccessibility(node.name);
            }
        }
        // A page that was turned to is read at once.
        if (nextPage != null && !nextPage.equals(page)) {
            focus(nextPage.hashCode() & 0x7fffffff);
        } else if (focused != NONE && find(nodes, focused) == null) {
            focused = NONE;
        }
        page = nextPage;
    }

    private static Node find(List<Node> nodes, int number) {
        for (Node node : nodes) {
            if (node.number() == number) {
                return node;
            }
        }
        return null;
    }

    @Override
    public AccessibilityNodeProvider getAccessibilityNodeProvider(View host) {
        return provider;
    }

    private AccessibilityEvent event(int type, int number) {
        AccessibilityEvent event = AccessibilityEvent.obtain(type);
        event.setPackageName(screen.getContext().getPackageName());
        if (number == NONE) {
            event.setSource(screen);
        } else {
            event.setSource(screen, number);
        }
        return event;
    }

    private void send(AccessibilityEvent event) {
        if (manager.isEnabled() && screen.getParent() != null) {
            screen.getParent().requestSendAccessibilityEvent(screen, event);
        }
    }

    private boolean focus(int number) {
        if (focused == number) {
            return false;
        }
        int before = focused;
        focused = number;
        screen.invalidate();
        if (before != NONE) {
            send(event(AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED, before));
        }
        send(event(AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUSED, number));
        return true;
    }

    /** A finger that explores the screen arrives as a mouse that moves over it. */
    private boolean hover(MotionEvent event) {
        if (!manager.isTouchExplorationEnabled()) {
            return false;
        }
        int now = NONE;
        if (event.getAction() != MotionEvent.ACTION_HOVER_EXIT) {
            // The last ones lie on top of the others.
            for (Node node : nodes) {
                if (node.area.contains((int) event.getX(), (int) event.getY())) {
                    now = node.number();
                }
            }
        }
        if (now != hovered) {
            if (now != NONE) {
                send(event(AccessibilityEvent.TYPE_VIEW_HOVER_ENTER, now));
            }
            if (hovered != NONE) {
                send(event(AccessibilityEvent.TYPE_VIEW_HOVER_EXIT, hovered));
            }
            hovered = now;
        }
        return true;
    }

    private final class Provider extends AccessibilityNodeProvider {
        @Override
        public AccessibilityNodeInfo createAccessibilityNodeInfo(int number) {
            if (number == HOST_VIEW_ID) {
                AccessibilityNodeInfo info = AccessibilityNodeInfo.obtain(screen);
                screen.onInitializeAccessibilityNodeInfo(info);
                for (Node node : nodes) {
                    info.addChild(screen, node.number());
                }
                return info;
            }
            Node node = find(nodes, number);
            if (node == null) {
                return null;
            }
            AccessibilityNodeInfo info = AccessibilityNodeInfo.obtain(screen, number);
            info.setParent(screen);
            info.setPackageName(screen.getContext().getPackageName());
            switch (node.kind) {
                case "Button":
                    info.setClassName(node.canSwitch
                            ? "android.widget.ToggleButton" : "android.widget.Button");
                    info.setContentDescription(node.name);
                    break;
                case "Field":
                    info.setClassName("android.widget.EditText");
                    info.setHintText(node.name);
                    info.setText(node.value);
                    info.setShowingHintText(node.value.isEmpty());
                    info.setEditable(true);
                    break;
                default:
                    info.setClassName("android.widget.TextView");
                    info.setText(node.name);
                    if (Build.VERSION.SDK_INT >= 28 && node.kind.equals("Heading")) {
                        info.setHeading(true);
                    }
                    break;
            }
            if (node.canSwitch) {
                info.setCheckable(true);
                info.setChecked(node.isOn);
            }
            int[] at = new int[2];
            screen.getLocationOnScreen(at);
            Rect area = new Rect(node.area);
            info.setBoundsInParent(area);
            area.offset(at[0], at[1]);
            info.setBoundsInScreen(area);
            info.setEnabled(true);
            info.setVisibleToUser(true);
            info.setAccessibilityFocused(number == focused);
            info.addAction(number == focused
                    ? AccessibilityAction.ACTION_CLEAR_ACCESSIBILITY_FOCUS
                    : AccessibilityAction.ACTION_ACCESSIBILITY_FOCUS);
            if (node.canPress()) {
                info.setClickable(true);
                info.addAction(AccessibilityAction.ACTION_CLICK);
            }
            return info;
        }

        @Override
        public boolean performAction(int number, int action, Bundle arguments) {
            if (number == HOST_VIEW_ID) {
                return screen.performAccessibilityAction(action, arguments);
            }
            Node node = find(nodes, number);
            if (node == null) {
                return false;
            }
            switch (action) {
                case AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS:
                    return focus(number);
                case AccessibilityNodeInfo.ACTION_CLEAR_ACCESSIBILITY_FOCUS:
                    if (focused != number) {
                        return false;
                    }
                    focused = NONE;
                    send(event(AccessibilityEvent.TYPE_VIEW_ACCESSIBILITY_FOCUS_CLEARED, number));
                    return true;
                case AccessibilityNodeInfo.ACTION_CLICK:
                    if (!node.canPress()) {
                        return false;
                    }
                    String id = node.id;
                    engine.run(app -> Native.pressNode(app, id));
                    send(event(AccessibilityEvent.TYPE_VIEW_CLICKED, number));
                    return true;
                default:
                    return false;
            }
        }
    }
}
