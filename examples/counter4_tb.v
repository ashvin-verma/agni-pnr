module counter4_tb;
    reg clk = 0;
    reg rst = 1;
    wire [3:0] q;
    integer errors = 0;
    integer i;

    counter4 uut(.clk(clk), .rst(rst), .q(q));

    task step;
        begin
            #1 clk = 1;
            #1 clk = 0;
        end
    endtask

    task check;
        input [3:0] expected;
        begin
            if (q !== expected) begin
                $display("FAIL: q=%b expected %b", q, expected);
                errors = errors + 1;
            end else begin
                $display("PASS: q=%b", q);
            end
        end
    endtask

    initial begin
        rst = 1; step; check(4'd0);
        rst = 0;
        for (i = 1; i <= 10; i = i + 1) begin
            step; check(i[3:0]);
        end
        rst = 1; step; check(4'd0);
        if (errors == 0)
            $display("ALL PASSED");
        else
            $display("%0d ERRORS", errors);
        $finish;
    end
endmodule
