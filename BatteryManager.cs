using System;
using System.Management;

public class OmenBatteryManager
{
    public void ReadBatterySettings()
    {
        try
        {
            string scope = @"root\HP\InstrumentedBIOS";
            ManagementScope managementScope = new ManagementScope(scope);
            managementScope.Connect();

            ObjectQuery query = new ObjectQuery("SELECT * FROM HP_BIOSSetting");
            ManagementObjectSearcher searcher = new ManagementObjectSearcher(managementScope, query);

            foreach (ManagementObject obj in searcher.Get())
            {
                string name = obj["Name"]?.ToString();
                string value = obj["Value"]?.ToString();
                if (name != null && name.Contains("Battery"))
                {
                    Console.WriteLine($"Einstellung: {name} | Wert: {value}");
                }
            }
        }
        catch (Exception ex)
        {
            Console.WriteLine($"Fehler: {ex.Message} (Läuft das Programm als Admin?)");
        }
    }

    public void SetBatteryLimit(string settingName, string newValue)
    {
        try
        {
            ManagementClass biosClass = new ManagementClass(@"root\HP\InstrumentedBIOS", "HP_BIOSSettingInterface", null);
            ManagementBaseObject inParams = biosClass.GetMethodParameters("SetBiosSetting");
            inParams["Name"] = settingName;
            inParams["Value"] = newValue;
            inParams["Password"] = ""; // Falls im BIOS gesetzt, hier Passwort eintragen
            
            ManagementBaseObject outParams = biosClass.InvokeMethod("SetBiosSetting", inParams, null);
            if ((uint)outParams["Return"] == 0)
                Console.WriteLine("Erfolgreich gesetzt.");
            else
                Console.WriteLine($"Fehler-Code: {outParams["Return"]}");
        }
        catch (Exception ex)
        {
            Console.WriteLine($"Fehler: {ex.Message}");
        }
    }
}
