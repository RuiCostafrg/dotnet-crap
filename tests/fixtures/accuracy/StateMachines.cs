using System.Collections.Generic;
using System.Threading.Tasks;

class StateMachineFixture {
    async Task<int> Fetch(bool enabled) {
        Hits.Mark("StateMachines.cs", 6); await Task.Yield();
        if (enabled) { Hits.Mark("StateMachines.cs", 7); return 1; }
        Hits.Mark("StateMachines.cs", 8); return 0;
    }
    IEnumerable<int> Enumerate(bool enabled) {
        if (enabled) { Hits.Mark("StateMachines.cs", 11); yield return 1; }
        Hits.Mark("StateMachines.cs", 12); yield return 0;
    }
}
