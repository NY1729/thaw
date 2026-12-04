const { format, addDays, differenceInDays, parseISO, startOfWeek } = require('date-fns');
exports.N = 3000;
exports.run = (i) => format(addDays(new Date(1700000000000), i), 'yyyy-MM-dd EEE').length + differenceInDays(parseISO('2024-03-05'), new Date(2023, 0, 1)) + startOfWeek(new Date(2024, 1, i % 28 + 1)).getDate();
