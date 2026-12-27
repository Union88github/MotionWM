# Changelog

## 0.1.2

Animations need less of the graphics card and of memory now, and more of the desktop moves instead of jumping. New: move and resize windows with **Win** and the mouse, like in Hyprland.

New:

- Hold **Left Win** and drag from anywhere inside a window: the left mouse button moves it, the right one resizes it. The app does not notice the click, and Start stays closed. `drag_with_win = false` turns it off.
- Drag the edge between two tiles with the mouse, and the neighbors follow while you drag.
- The color of the border fades when the focus moves to another window. `border_ms` sets how long that takes.
- Floating windows stay above the tiles, also when you click on a tile. Set `topmost = false` in a rule if you do not want that.
- Dialogs stay visible while the tiles below them move, and so do widgets on the desktop. Before, they were gone until the motion had ended.
- Windows glide to their places when MotionWM starts, after a pause, after a reload with other gaps, and when a bar takes or gives back room.
- MotionWM follows the **Animation effects** switch in the settings of Windows. `follow_windows = false` animates anyway.
- Nothing is drawn above a game or a video that fills the display.

Lighter:

- On a large HDR display, motion takes about a quarter to a half less time on the graphics card. That depends on the motion, and on how fast the memory runs at that moment. On an ordinary display, it takes up to a quarter less.
- Pictures of windows take half of the memory on HDR displays, and MotionWM keeps no more than it needs. After hours of work it uses as much as at the start.
- The tray icon needs 3 MB instead of 29 MB.

Smoother:

- Motions start twice as fast. MotionWM builds the tiles when **Left Win** or **Left Alt** goes down, so the first moving frame appears after 28 ms on average instead of 55 ms at 60 Hz.
- Every motion starts with the same first step, also while another program keeps the graphics card busy. Before, it could start with a jump of up to two thirds of the way.
- An app that is not done yet no longer shows empty or grey parts. This was visible most of all in Chrome and Electron apps at 125 %.
- Status bars, scroll bars and window buttons stay on the moving edge after every resize.
- A tile no longer goes back to an older picture while you resize it.
- Several quick commands in a row no longer flash, and an interrupted motion keeps its speed.
- Tiles stay in one piece when one motion follows right after another. Before, their edge could stay behind for a moment as a line across the app, most of all on a busy PC. A second close button and a thin line no longer flash up in a window that gets smaller.
- All windows of a motion start together, also right after a pause or the start.
- Covered windows start in their own colors.
- Transparent terminals and other see-through apps stay as transparent in motion as they are at rest. Before, they turned dark for a moment.

Fixed:

- After an app had closed, MotionWM could lose its live pictures, or hang when you stopped it.
- MotionWM could crash in the capture code of Windows, rarely and after an app had closed.
- After a crash, windows get back their title bars and opacity as well, not only hidden windows. The tray, `motionwm recover` and the next start all do that. Apps that are busy get more time to answer when MotionWM stops.

## 0.1.1

Update if you use a status bar or more than one display, or if you leave MotionWM running for days: 0.1.0 never gives some of its memory back.

- MotionWM no longer grows in memory. Every change of a display left about 45 MB and 17 threads behind, which includes each time a bar started again. After a day of work on a bar, that added up to 10 GB.
- Windows stay in place while a bar or Explorer starts again.
- Windows of hidden workspaces stay hidden after Explorer has started again.
- Animations return after the graphics driver has started again, for example because of an update.
- Apps open in one step, in their own color from the first picture, and the page fades in.
- Content moves like in the app itself: centered pages stay in the middle, chats and players stay at the lower edge.
- MotionWM notices sooner that an app is done. In the demo, the last visible change comes after 167 ms instead of 317 ms, and after 183 ms instead of 900 ms in the slowest case.
- Resizing with a held key flows from step to step, and all apps get their next size together.
- See-through windows no longer show the text of the window below while they pass over it.
- Fewer flashes: at the first step of a resize, when a tile is pressed again, and when windows are left behind.
- Settings shows the right durations for options that are not in your configuration file.
- The ZIP unpacks with every program, and `sha256sum -c` accepts `SHA256SUMS.txt`.

## 0.1.0

The first release with an installer.

- Tiling with nine layouts, per-display workspaces, groups, floating windows, app rules and custom shortcuts.
- Animations that start within a few frames and continue from where windows are when you interrupt them. Each display finishes its own motion.
- Settings window, tray icon, and a configuration file that reloads while you work.
- Windows return to their place after a restart, and hidden windows after a crash.

Fixed on the way to this release:

- See-through windows stay see-through while they move, and the opacity settings now work for browsers and Electron apps.
- Motion needs less graphics power, because Windows no longer draws the windows that the animation covers.
- A lone tap on Left Win opens Start when no launcher runs.
- The switches in Settings no longer have black corners.
