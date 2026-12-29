# Backup calendar

Python 2.9.25 at `59407954` uses the same chooser for Backup and History. See `ui_qt/widgets/backup_calendar.py` lines 136–148 and 169–207, and `ui_qt/widgets/history_calendar.py` lines 882–889 and 1528–1552. The Rust UI now shares `CalendarMonthPicker.tsx` between both calendars. Click the month or press M, then use Y to switch between months and years. Arrows move focus, Page Up and Page Down step through years or pages, Enter selects and Escape backs out one level. T or Home returns to the current month.

The Backup grid uses local calendar dates, including across clock changes. It labels saved and planned backups separately, even on the same day. Counts include the latest backup and planned dates through 366 days ahead. Unlike the History-based Python chooser, Rust lets users advance beyond the current year directly to inspect planned backups. Moving through the chooser leaves the selected date unchanged until a selection is made.

Three `backupCalendar.test.tsx` tests passed for leap days, weekly plans, disabled schedules, the count horizon, labels and keyboard focus. The headless `--profile-import` preview passed at four viewport sizes, including 650 × 660 with 130% text. It exercised opening, backing out with Escape, changing years, choosing a month and returning to today. The checks use synthetic data and do not create backups.
